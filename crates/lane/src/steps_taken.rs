use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::Value;
use tracker::{
    ADD_UNIT_STEP, AT_BASE_STEP, GATE_BASE_STEP, LANDING_PUSH_STEP, PULL_REQUEST_LANDED_STEP,
    PULL_REQUEST_STEP, PULL_REQUEST_SYNC_STEP, UnitId, WAIT_STEP,
};

use crate::attempt_steps::{Recorded, StepKind, on_one_line, parsed, recorded};
use crate::build::{BUILD_STEP, PLACE_STEP};
use crate::check_again::CHECK_PAUSE_STEP;
use crate::command::RUN_STEP;
use crate::gather::GATHER_STEP;
use crate::land::LANDING_REBASE_STEP;
use crate::land::stack::{STACK_PUSH_STEP, STACK_REBASE_STEP, STACK_STEP};
use crate::measure::{CHECK_OUT_STEP, MEASURE_HEAD_STEP};
use crate::observe::OBSERVE_STEP;
use crate::open_failure::RUN_AGAIN_STEP;
use crate::pictures::PICTURES_STEP;
use crate::pull_request::{
    BASE_SYNC_STEP, IN_A_STACK_STEP, MERGED_ALREADY_STEP, PREVIOUS_REMOVAL_STEP,
    PULL_REQUEST_COMMENT_STEP, PULL_REQUEST_FINDINGS_STEP, PULL_REQUEST_MERGE_STEP,
    PULL_REQUEST_PUSH_STEP,
};
use crate::remarks_heard::{REMARKS_HEARD_STEP, REMARKS_STEP};
use crate::repair_again::REPAIR_PAUSE_STEP;
use crate::repair_note::REPAIR_NOTES_STEP;
use crate::resolver::RESOLVE_STEP;
use crate::since_pass::SINCE_PASS_STEP;
use crate::start::START_STEP;
use crate::tries::START_OVER_STEP;
use crate::unit_time::{TimedStep, UnitTime, WaitedFor};
use crate::workspace::{
    BASE_WORKSPACE_STEP, LANDING_WORKSPACE_STEP, REBASE_START_STEP, REBASE_STEP, TIP_STEP,
    WORKSPACE_STEP,
};
use crate::{Error, Scopes};

const BETWEEN_STEPS: &str = "between steps";
const FINISHED: &str = "finished";
const ORDINALS: [&str; 10] = [
    "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth",
];
const OUTCOME_FIELDS: [&str; 10] = [
    "verdict", "ended", "gathered", "observed", "placed", "rebase", "push", "pushed", "merge",
    "at_base",
];
const OUTCOMES_THAT_SAY_NO_MORE_THAN_FINISHED: [&str; 7] = [
    "content", "pictures", "value", "files", "onto", "to", "unknown",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhichAttempt {
    Last,
    Number(u32),
    Every,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Waited {
    #[serde(rename = "for")]
    pub waited_for: WaitedFor,
    pub ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepTaken {
    pub attempt: u32,
    pub step: Option<u32>,
    pub kind: Option<String>,
    pub name: String,
    pub given: Value,
    pub started_at: Timestamp,
    pub ms: i64,
    pub waited: Vec<Waited>,
    pub finished: bool,
    pub ended: Option<String>,
    pub reused: bool,
    pub said: Option<String>,
}

impl StepTaken {
    pub fn ending(&self) -> String {
        if self.step.is_none() {
            return String::from("-");
        }
        let mut ending = match self.ended.as_deref() {
            _ if !self.finished => String::from("unfinished"),
            None => String::from(FINISHED),
            Some("pass") => String::from("passed"),
            Some("fail") => String::from("failed"),
            Some("fix") => String::from("sent back"),
            Some(outcome) => outcome.replace('_', " "),
        };
        if self.reused {
            ending.push_str(", reused from an earlier run");
        }
        if let Some(said) = &self.said {
            ending.push_str(": ");
            ending.push_str(said);
        }
        ending
    }
}

struct Row {
    kind: String,
    input: Value,
    result: Option<Value>,
}

impl Row {
    fn given(&self, field: &str) -> &str {
        self.input
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    fn continues_a_session(&self) -> bool {
        self.input
            .get("continues")
            .is_some_and(|session| !session.is_null())
    }

    fn lost_its_tools(&self) -> bool {
        self.result
            .as_ref()
            .and_then(|result| result.get("lost_tools")?.as_bool())
            .unwrap_or(false)
    }

    fn found_a_conflict(&self) -> bool {
        self.result
            .as_ref()
            .and_then(|result| result.get("conflicted")?.as_array())
            .is_some_and(|files| !files.is_empty())
    }

    fn outcome(&self) -> Option<String> {
        let result = self.result.as_ref()?;
        if let Some(code) = result.pointer("/how/code").and_then(Value::as_i64) {
            return Some(String::from(if code == 0 { "pass" } else { "fail" }));
        }
        let of = result.get("how").unwrap_or(result);
        OUTCOME_FIELDS
            .iter()
            .find_map(|field| of.get(field)?.as_str())
            .filter(|outcome| !OUTCOMES_THAT_SAY_NO_MORE_THAN_FINISHED.contains(outcome))
            .map(String::from)
    }

    fn said(&self) -> Option<String> {
        let result = self.result.as_ref()?;
        if let Some(code) = result.pointer("/how/code").and_then(Value::as_i64) {
            return (code != 0).then(|| format!("exit {code}"));
        }
        ["report", "why", "question", "how", "findings"]
            .into_iter()
            .find_map(|field| result.get(field)?.as_str())
            .or_else(|| result.pointer("/how/why")?.as_str())
            .or_else(|| result.as_str())
            .and_then(first_line)
    }
}

fn first_line(text: &str) -> Option<String> {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .map(on_one_line)
}

fn starts_of_texts(given: &Value) -> Value {
    match given {
        Value::String(text) => Value::String(on_one_line(text)),
        Value::Array(all) => all.iter().map(starts_of_texts).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (name.clone(), starts_of_texts(value)))
            .collect(),
        other => other.clone(),
    }
}

fn numbered(number: usize, noun: &str) -> String {
    match ORDINALS.get(number.saturating_sub(1)) {
        Some(ordinal) => format!("{ordinal} {noun}"),
        None => format!("{noun} {number}"),
    }
}

#[derive(Default)]
struct Rounds {
    attempt: u32,
    to_repair: BTreeSet<String>,
    repairs: usize,
    reviews_with_a_verdict: usize,
    last_review: Option<LastReview>,
    last_session: Option<(String, bool)>,
    starts_a_new_try: bool,
}

struct LastReview {
    name: String,
    gave_a_verdict: bool,
    lost_its_tools: bool,
}

impl Rounds {
    fn session(&mut self, finished_its_work: bool) -> String {
        let name = if std::mem::take(&mut self.starts_a_new_try) {
            String::from("session, new try")
        } else if !self.to_repair.is_empty() {
            self.repairs += 1;
            format!("session, {}", numbered(self.repairs, "repair"))
        } else {
            match &self.last_session {
                None => String::from("session"),
                Some((_, true)) => String::from("session, again"),
                Some((name, false)) if name.ends_with("continued") => name.clone(),
                Some((name, false)) => format!("{name}, continued"),
            }
        };
        self.to_repair.clear();
        self.last_session = Some((name.clone(), finished_its_work));
        name
    }

    fn review(&mut self, row: &Row, outcome: Option<&str>) -> String {
        let name = match &self.last_review {
            Some(last) if row.continues_a_session() && last.lost_its_tools => {
                format!("{}, continued", last.name)
            }
            _ if row.continues_a_session() => {
                return String::from("review, asked what else it found");
            }
            last => {
                let round = match self.reviews_with_a_verdict {
                    0 => String::from("review"),
                    earlier => format!("review, {}", numbered(earlier + 1, "round")),
                };
                match last {
                    Some(last) if !last.gave_a_verdict => format!("{round}, again"),
                    _ => round,
                }
            }
        };
        let gave_a_verdict = matches!(outcome, Some("pass" | "fix" | "another_approach"));
        self.reviews_with_a_verdict += usize::from(gave_a_verdict);
        self.last_review = Some(LastReview {
            name: name.clone(),
            gave_a_verdict,
            lost_its_tools: row.lost_its_tools(),
        });
        name
    }

    fn start_over(&mut self) {
        *self = Rounds {
            attempt: self.attempt,
            starts_a_new_try: true,
            ..Rounds::default()
        };
    }

    fn judged(&mut self, by: &str, outcome: Option<&str>) {
        match outcome {
            Some("pass") => {
                self.to_repair.remove(by);
            }
            Some("fail" | "fix" | "another_approach") => {
                self.to_repair.insert(by.to_owned());
            }
            _ => {}
        }
    }

    fn name(&mut self, row: &Row, step: &TimedStep, recorded: Option<&Recorded>) -> String {
        let outcome = recorded.and_then(Recorded::ended);
        match recorded.map(|recorded| (recorded.kind, recorded)) {
            Some((StepKind::Session, _)) => self.session(outcome == Some("done")),
            Some((StepKind::Review, _)) => {
                let name = self.review(row, outcome);
                self.judged("review", outcome);
                name
            }
            Some((StepKind::Check, recorded)) => {
                let check = recorded.check.as_deref().unwrap_or_default();
                let name = format!("check {check}");
                if recorded.at_base {
                    return format!("{name} at the base");
                }
                self.judged(&name, outcome);
                name
            }
            None => {
                if row.kind == START_OVER_STEP {
                    self.start_over();
                }
                let sent_back = row.kind == PULL_REQUEST_FINDINGS_STEP && row.result.is_some();
                if sent_back || row.found_a_conflict() {
                    self.to_repair.insert(String::from("pull request"));
                }
                name_of_another_step(row, step)
            }
        }
    }
}

fn name_of_another_step(row: &Row, step: &TimedStep) -> String {
    let with = |words: &str, field: &str| format!("{words} {}", row.given(field));
    let name = match row.kind.as_str() {
        WAIT_STEP => match &step.waits_on {
            Some(on) => {
                let on: Vec<String> = on.iter().map(ToString::to_string).collect();
                format!("wait on {}", on.join(", "))
            }
            None => String::from("wait"),
        },
        RUN_STEP => with("run", "name"),
        START_STEP => with("start job", "name"),
        BUILD_STEP => with("build", "name"),
        PLACE_STEP => with("put in place build", "build"),
        GATHER_STEP => with("gather", "name"),
        PICTURES_STEP => String::from("gather pictures"),
        OBSERVE_STEP => with("observe", "name"),
        ADD_UNIT_STEP => with("file child unit", "key"),
        CHECK_PAUSE_STEP => with("pause before running again check", "check"),
        SINCE_PASS_STEP => with("list what landed since the last pass of check", "check"),
        AT_BASE_STEP | GATE_BASE_STEP => with("look up at the base check", "check"),
        START_OVER_STEP => String::from("start over for another approach"),
        WORKSPACE_STEP => String::from("make the work tree"),
        TIP_STEP => String::from("make the work tree at the branch's tip"),
        LANDING_WORKSPACE_STEP => String::from("make the landing's work tree"),
        BASE_WORKSPACE_STEP => String::from("make a work tree at the base"),
        CHECK_OUT_STEP => with("check out", "commit"),
        MEASURE_HEAD_STEP => String::from("read the work tree's commit"),
        REBASE_START_STEP => String::from("begin a rebase onto the branch's tip"),
        REBASE_STEP => String::from("rebase onto the branch's tip"),
        LANDING_REBASE_STEP => String::from("rebase to land"),
        LANDING_PUSH_STEP => String::from("push to land"),
        STACK_STEP => String::from("choose the changes to land together"),
        STACK_REBASE_STEP => String::from("stack the changes on the branch"),
        STACK_PUSH_STEP => String::from("push the stack to land"),
        PULL_REQUEST_STEP => String::from("open the pull request"),
        PULL_REQUEST_SYNC_STEP => String::from("take in the pull request's branch"),
        BASE_SYNC_STEP => String::from("merge the base branch in"),
        RESOLVE_STEP => String::from("settle conflicts without a session"),
        PULL_REQUEST_PUSH_STEP => String::from("push to the pull request"),
        PULL_REQUEST_FINDINGS_STEP => String::from("read what the pull request needs"),
        REPAIR_NOTES_STEP => String::from("read the notes for the repair"),
        REMARKS_STEP => String::from("read the remarks on the pull request"),
        REMARKS_HEARD_STEP => String::from("record which remarks were heard"),
        REPAIR_PAUSE_STEP => String::from("pause before asking for the repair again"),
        RUN_AGAIN_STEP => String::from("choose the failed checks to run again"),
        PULL_REQUEST_COMMENT_STEP => String::from("comment on the pull request"),
        PREVIOUS_REMOVAL_STEP => String::from("read the last removal from the merge queue"),
        PULL_REQUEST_MERGE_STEP => String::from("merge the pull request"),
        MERGED_ALREADY_STEP => String::from("look whether the pull request is merged already"),
        IN_A_STACK_STEP => String::from("look whether the pull request is in a stack"),
        PULL_REQUEST_LANDED_STEP => String::from("record that the pull request landed"),
        unknown => unknown.to_owned(),
    };
    on_one_line(&name)
}

#[derive(Default)]
struct Cut {
    waited: BTreeMap<(u32, u32), BTreeMap<WaitedFor, i64>>,
    held_until: BTreeMap<(u32, u32), i64>,
    between: Vec<Between>,
}

struct Between {
    attempt: u32,
    waited_for: WaitedFor,
    from: i64,
    until: i64,
}

impl Cut {
    fn of(time: &UnitTime) -> Cut {
        let mut cut = Cut::default();
        for stretch in time.stretches.iter().filter(|it| it.runs_steps()) {
            for piece in time.pieces(stretch) {
                if let Some(step) = piece.step {
                    let at = (step.attempt, step.seq);
                    cut.held_until.insert(at, piece.until);
                    if let Some(waited_for) = piece.waited_for() {
                        *cut.waited
                            .entry(at)
                            .or_default()
                            .entry(waited_for)
                            .or_default() += piece.until - piece.from;
                    }
                } else if let Some(waited_for) = piece.waited_for() {
                    cut.waits_between(Between {
                        attempt: stretch.attempt,
                        waited_for,
                        from: piece.from,
                        until: piece.until,
                    });
                }
            }
        }
        cut
    }

    fn waits_between(&mut self, next: Between) {
        match self.between.last_mut() {
            Some(last)
                if (last.attempt, last.waited_for, last.until)
                    == (next.attempt, next.waited_for, next.from) =>
            {
                last.until = next.until;
            }
            _ => self.between.push(next),
        }
    }
}

impl Between {
    fn taken(&self, unit: UnitId) -> Result<StepTaken, Error> {
        let ms = self.until - self.from;
        Ok(StepTaken {
            attempt: self.attempt,
            step: None,
            kind: None,
            name: String::from(BETWEEN_STEPS),
            given: Value::Null,
            started_at: at(unit, self.from)?,
            ms,
            waited: vec![Waited {
                waited_for: self.waited_for,
                ms,
            }],
            finished: true,
            ended: None,
            reused: false,
            said: None,
        })
    }
}

fn at(unit: UnitId, ms: i64) -> Result<Timestamp, Error> {
    Ok(
        Timestamp::from_millisecond(ms).map_err(|_| tracker::Error::Corrupt {
            id: unit,
            column: "effect.started_at",
            value: ms.to_string(),
        })?,
    )
}

fn rows(
    conn: &Connection,
    unit: UnitId,
    attempt: Option<u32>,
) -> Result<BTreeMap<(u32, u32), Row>, Error> {
    Ok(conn
        .prepare(
            "SELECT attempt, seq, kind, input, result FROM effect
             WHERE unit = ?1 AND (?2 IS NULL OR attempt = ?2)",
        )?
        .query_map(params![unit.0, attempt], |row| {
            let input: String = row.get(3)?;
            let result: Option<String> = row.get(4)?;
            Ok((
                (row.get(0)?, row.get(1)?),
                Row {
                    kind: row.get(2)?,
                    input: parsed(Some(&input)),
                    result: result.map(|result| parsed(Some(&result))),
                },
            ))
        })?
        .collect::<Result<_, _>>()?)
}

pub fn steps_taken(
    conn: &Connection,
    unit: UnitId,
    which: WhichAttempt,
    scopes: Option<&Scopes>,
    now: Timestamp,
) -> Result<Vec<StepTaken>, Error> {
    let attempt = match which {
        WhichAttempt::Last => Some(conn.query_row(
            "SELECT attempt FROM unit WHERE id = ?1",
            params![unit.0],
            |row| row.get(0),
        )?),
        WhichAttempt::Number(attempt) => Some(attempt),
        WhichAttempt::Every => None,
    };
    let asked = |of: u32| attempt.is_none_or(|attempt| attempt == of);
    let time = UnitTime::read(conn, unit, scopes, now)?;
    let cut = Cut::of(&time);
    let rows = rows(conn, unit, attempt)?;
    let mut rounds = Rounds::default();
    let mut known: BTreeMap<u32, Recorded> = BTreeMap::new();
    let mut taken = Vec::new();
    for step in time.steps.iter().filter(|step| asked(step.attempt)) {
        let place = (step.attempt, step.seq);
        let Some(row) = rows.get(&place) else {
            continue;
        };
        if rounds.attempt != step.attempt {
            rounds = Rounds {
                attempt: step.attempt,
                ..Rounds::default()
            };
            known = recorded(conn, unit, Some(step.attempt))?
                .into_iter()
                .map(|recorded| (recorded.seq, recorded))
                .collect();
        }
        let recorded = known.get(&step.seq);
        let until = match step.ended_at {
            Some(_) => step.until,
            None => cut.held_until.get(&place).copied().unwrap_or(step.from),
        };
        taken.push(StepTaken {
            attempt: step.attempt,
            step: Some(step.seq),
            kind: Some(step.kind.clone()),
            name: rounds.name(row, step, recorded),
            given: starts_of_texts(&row.input),
            started_at: at(unit, step.from)?,
            ms: until - step.from,
            waited: cut.waited.get(&place).map_or_else(Vec::new, |waited| {
                waited
                    .iter()
                    .map(|(waited_for, ms)| Waited {
                        waited_for: *waited_for,
                        ms: *ms,
                    })
                    .collect()
            }),
            finished: step.ended_at.is_some(),
            ended: recorded
                .and_then(Recorded::ended)
                .map(String::from)
                .or_else(|| row.outcome()),
            reused: recorded.is_some_and(Recorded::reused),
            said: row.said(),
        });
    }
    for between in cut.between.iter().filter(|it| asked(it.attempt)) {
        taken.push(between.taken(unit)?);
    }
    taken.sort_by_key(|step| (step.attempt, step.started_at));
    Ok(taken)
}
