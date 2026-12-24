use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use lane::CheckAnswer;
use logdb::{EventRow, Filter, Reader};
use serde::Deserialize;
use serde_json::Value;
use wf::report::{BASH_TOOL, SessionKey, session_of};

use crate::check::{NamedChecks, Outcome, Tally};
use crate::facts::{Ended, Facts, Source, StartedBy};
use crate::reading::{CLAUDE_CODE, edits};

const STARTED: &str = "worker.selected";
const ENDED: [&str; 2] = ["session.ended", "review.ended"];
const CHECK_TRIED: &str = "check.tried";
const GUIDE_GIVEN: &str = "guide.delivered";
const REFUSED: &str = "refusal";
const TOLD_THE_AGENT: &str = "for_agent";
const CLAUDE: &str = "claude";

const HOOKS_HEARD: &str = "
SELECT DISTINCT json_extract(fields, '$.session') FROM span
WHERE name = 'hook' AND json_extract(fields, '$.session') IS NOT NULL";

const HOOK_ANSWERS: &str = "
SELECT json_extract(span.fields, '$.session'), json_extract(event.fields, '$.handler'),
  json_extract(event.fields, '$.answered')
FROM event JOIN span ON span.id = event.span
WHERE event.name = 'hook.answered' AND json_extract(span.fields, '$.session') IS NOT NULL";

const CHECKS_OFFERED: &str = "
SELECT DISTINCT json_extract(input, '$.may_run') FROM state.effect
WHERE kind IN ('session', 'review') AND json_valid(input)
  AND json_type(input, '$.may_run') = 'array'";

#[derive(Deserialize)]
struct Offered {
    command: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct Run {
    session: Option<String>,
    unit: i64,
    attempt: i64,
    effect: Option<i64>,
    app: Option<String>,
    model: Option<String>,
    workspace: Option<PathBuf>,
    calls: Option<u64>,
    started_at: Option<Timestamp>,
    ended_at: Option<Timestamp>,
    answered: bool,
}

#[derive(Debug, Clone, Default)]
struct Heard {
    guards: BTreeMap<String, u64>,
    guides: BTreeMap<String, u64>,
}

struct CallMade {
    tool: String,
    input: String,
}

#[derive(Default)]
pub(crate) struct Log {
    reader: Option<Reader>,
    lanes: BTreeMap<String, BTreeMap<i64, Run>>,
    heard: HashMap<String, Heard>,
    pub(crate) checks_offered: Vec<Vec<String>>,
    pub(crate) lane_sessions_without_an_id: usize,
}

fn text(fields: &Value, name: &str) -> Option<String> {
    fields[name].as_str().map(str::to_owned)
}

fn at(row: &EventRow) -> anyhow::Result<Timestamp> {
    Timestamp::from_microsecond(row.at_micros)
        .with_context(|| format!("event {} of the log has a time out of range", row.id))
}

fn named(name: &str) -> Filter {
    Filter {
        name: Some(name.to_owned()),
        limit: u32::MAX,
        ..Filter::default()
    }
}

fn app_of(provider: &str) -> &str {
    match provider {
        CLAUDE => CLAUDE_CODE,
        other => other,
    }
}

fn sum_if_all_known(counts: impl IntoIterator<Item = Option<u64>>) -> Option<u64> {
    counts.into_iter().sum()
}

impl Log {
    pub(crate) fn open(state_dir: &Path) -> anyhow::Result<Log> {
        let path = wf::log_path(state_dir);
        if !path.try_exists()? {
            return Ok(Log::default());
        }
        let store = state_dir.join(wf::DATABASE_FILE);
        let store = store.try_exists()?.then_some(store);
        let reader = Reader::open(&path, store.as_deref())
            .with_context(|| format!("cannot read the log at {}", path.display()))?;
        let mut log = Log::default();
        log.read_lanes(&reader, state_dir)?;
        log.read_hooks(&reader)?;
        if store.is_some() {
            log.checks_offered = checks_offered(&reader)?;
        }
        log.reader = Some(reader);
        Ok(log)
    }

    fn read_lanes(&mut self, reader: &Reader, state_dir: &Path) -> anyhow::Result<()> {
        let state_dir = state_dir.canonicalize()?;
        let mut runs: BTreeMap<i64, Run> = BTreeMap::new();
        for name in [STARTED].into_iter().chain(ENDED) {
            for row in reader.events(&named(name))? {
                let Some(SessionKey::OfUnit {
                    unit,
                    attempt,
                    job: Some(job),
                }) = session_of(&row.fields)
                else {
                    continue;
                };
                let run = runs.entry(job).or_default();
                run.unit = unit;
                run.attempt = attempt;
                run.session = text(&row.fields, "session").or(run.session.take());
                run.app = text(&row.fields, "provider")
                    .map(|provider| app_of(&provider).to_owned())
                    .or(run.app.take());
                if name == STARTED {
                    run.started_at = Some(at(&row)?);
                    run.workspace = u32::try_from(attempt)
                        .ok()
                        .map(|attempt| lane::work_tree(&state_dir, wf::UnitId(unit), attempt));
                    continue;
                }
                run.ended_at = Some(at(&row)?);
                run.effect = row.fields["effect"].as_i64();
                run.model = text(&row.fields, "reported_model");
                run.workspace = text(&row.fields, "workspace")
                    .map(PathBuf::from)
                    .or(run.workspace.take());
                run.calls = row.fields["tool_calls"].as_u64();
                let answer = text(&row.fields, "said").or(text(&row.fields, "reviewed"));
                run.answered = answer.is_some_and(|answer| {
                    matches!(
                        answer.as_str(),
                        "done" | "cant" | "needs" | "hands_back" | "waits" | "pass" | "fix"
                    )
                });
            }
        }
        for (job, run) in runs {
            match run.session.clone() {
                Some(session) => {
                    self.lanes.entry(session).or_default().insert(job, run);
                }
                None => self.lane_sessions_without_an_id += 1,
            }
        }
        Ok(())
    }

    fn read_hooks(&mut self, reader: &Reader) -> anyhow::Result<()> {
        for row in reader.query(HOOKS_HEARD)?.rows {
            if let [Value::String(session)] = row.as_slice() {
                self.heard.entry(session.clone()).or_default();
            }
        }
        for row in reader.query(HOOK_ANSWERS)?.rows {
            let [
                Value::String(session),
                Value::String(handler),
                Value::String(answered),
            ] = row.as_slice()
            else {
                continue;
            };
            let heard = self.heard.entry(session.clone()).or_default();
            let counted = match answered.as_str() {
                REFUSED => &mut heard.guards,
                TOLD_THE_AGENT if handler != wf::start::START_TEXT => &mut heard.guides,
                _ => continue,
            };
            *counted.entry(handler.clone()).or_default() += 1;
        }
        for row in reader.events(&named(GUIDE_GIVEN))? {
            if let Some((session, guide)) =
                text(&row.fields, "session").zip(text(&row.fields, "guide"))
            {
                let heard = self.heard.entry(session).or_default();
                *heard.guides.entry(guide).or_default() += 1;
            }
        }
        Ok(())
    }

    pub(crate) fn lane_sessions(&self) -> impl Iterator<Item = (&str, Vec<PathBuf>)> {
        self.lanes.iter().map(|(session, runs)| {
            let workspaces = runs.values().filter_map(|run| run.workspace.clone());
            (session.as_str(), workspaces.collect())
        })
    }

    pub(crate) fn add_to(&self, facts: &mut Facts) {
        if let Some(run) = self
            .lanes
            .get(&facts.session)
            .and_then(|runs| runs.values().next())
        {
            facts.started_by = Some(StartedBy::Lane {
                unit: run.unit,
                attempt: run.attempt,
            });
        }
        if let Some(heard) = self.heard.get(&facts.session) {
            facts.guards = Some(heard.guards.clone());
            facts.guides = Some(heard.guides.clone());
        }
    }

    pub(crate) fn facts_of(
        &self,
        sessions: &[&str],
        named: &NamedChecks,
    ) -> anyhow::Result<Vec<Facts>> {
        let Some(reader) = &self.reader else {
            return Ok(Vec::new());
        };
        let wanted: Vec<(&str, &BTreeMap<i64, Run>)> = sessions
            .iter()
            .filter_map(|session| Some((*session, self.lanes.get(*session)?)))
            .collect();
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let jobs = wanted.iter().flat_map(|(_, runs)| runs.keys());
        let calls = calls_of(reader, jobs)?;
        let answers = answers_of_checks(reader)?;
        Ok(wanted
            .into_iter()
            .map(|(session, runs)| {
                let mut facts = facts_in_log(session, runs, &calls, &answers, named);
                self.add_to(&mut facts);
                facts
            })
            .collect())
    }
}

fn checks_offered(reader: &Reader) -> anyhow::Result<Vec<Vec<String>>> {
    let mut commands = Vec::new();
    for row in reader.query(CHECKS_OFFERED)?.rows {
        if let [Value::String(offered)] = row.as_slice()
            && let Ok(offered) = serde_json::from_str::<Vec<Offered>>(offered)
        {
            commands.extend(offered.into_iter().map(|offered| offered.command));
        }
    }
    Ok(commands)
}

fn calls_of<'a>(
    reader: &Reader,
    jobs: impl Iterator<Item = &'a i64>,
) -> anyhow::Result<HashMap<i64, Vec<CallMade>>> {
    let jobs: Vec<String> = jobs.map(i64::to_string).collect();
    let rows = reader.query(&format!(
        "SELECT json_extract(fields, '$.job'), json_extract(fields, '$.tool'), json_extract(fields, '$.input')
         FROM event WHERE name IN ('session.tool', 'review.tool')
           AND json_extract(fields, '$.job') IN ({}) ORDER BY id",
        jobs.join(", ")
    ))?;
    let mut calls: HashMap<i64, Vec<CallMade>> = HashMap::new();
    for row in rows.rows {
        if let [job, Value::String(tool), Value::String(input)] = row.as_slice()
            && let Some(job) = job.as_i64()
        {
            calls.entry(job).or_default().push(CallMade {
                tool: tool.clone(),
                input: input.clone(),
            });
        }
    }
    Ok(calls)
}

type Step = (i64, i64, i64);
type AnswersOfChecks = HashMap<Step, Vec<(String, Option<CheckAnswer>)>>;

fn answers_of_checks(reader: &Reader) -> anyhow::Result<AnswersOfChecks> {
    let mut answers = AnswersOfChecks::new();
    for row in reader.events(&named(CHECK_TRIED))? {
        let field = |name: &str| row.fields[name].as_i64();
        if let (Some(unit), Some(attempt), Some(effect), Some(check)) = (
            field("unit"),
            field("attempt"),
            field("effect"),
            text(&row.fields, "check"),
        ) {
            let answer =
                text(&row.fields, "verdict").and_then(|verdict| CheckAnswer::of_verdict(&verdict));
            answers
                .entry((unit, attempt, effect))
                .or_default()
                .push((check, answer));
        }
    }
    Ok(answers)
}

#[derive(Default)]
struct SeenInCalls {
    edits: Option<u64>,
    checks_in_shell: Option<u64>,
}

fn seen_in_calls(run: &Run, calls: &[CallMade], named: &NamedChecks) -> SeenInCalls {
    if run.calls != u64::try_from(calls.len()).ok() {
        return SeenInCalls::default();
    }
    let mut seen = SeenInCalls {
        edits: Some(0),
        checks_in_shell: Some(0),
    };
    for call in calls {
        let command = (call.tool == BASH_TOOL).then_some(call.input.as_str());
        let may_be_cut =
            command.is_some_and(|text| text.chars().count() >= lane::BASH_COMMAND_CHARS);
        let edit = edits(&call.tool, command, run.workspace.as_deref());
        let checks = command.map_or(0, |command| named.run_by(command).len());
        seen.edits = seen
            .edits
            .filter(|_| edit || !may_be_cut)
            .map(|edits| edits + u64::from(edit));
        seen.checks_in_shell = seen
            .checks_in_shell
            .filter(|_| !may_be_cut)
            .map(|run| run + checks as u64);
    }
    seen
}

fn facts_in_log(
    session: &str,
    runs: &BTreeMap<i64, Run>,
    calls: &HashMap<i64, Vec<CallMade>>,
    answers: &AnswersOfChecks,
    named: &NamedChecks,
) -> Facts {
    let seen: Vec<SeenInCalls> = runs
        .iter()
        .map(|(job, run)| seen_in_calls(run, calls.get(job).map_or(&[], Vec::as_slice), named))
        .collect();
    let last = runs.values().next_back();
    let checks_in_shell = sum_if_all_known(seen.iter().map(|seen| seen.checks_in_shell));
    let steps: Option<Vec<Step>> = runs
        .values()
        .map(|run| Some((run.unit, run.attempt, run.effect?)))
        .collect();
    let checks = checks_in_shell.zip(steps).map(|(in_shell, mut steps)| {
        steps.dedup();
        let mut tally = Tally::default();
        for (check, answer) in steps.iter().filter_map(|step| answers.get(step)).flatten() {
            tally.asked(check, *answer);
        }
        for _ in 0..in_shell {
            tally.ended(Outcome::Unknown);
        }
        tally.checks()
    });
    let models: Option<Vec<String>> = runs.values().map(|run| run.model.clone()).collect();
    Facts {
        session: session.to_owned(),
        started_by: None,
        app: last
            .and_then(|run| run.app.clone())
            .unwrap_or_else(|| String::from("unknown")),
        models: models.map(|models| {
            let mut distinct: Vec<String> = Vec::new();
            for model in models {
                if !distinct.contains(&model) {
                    distinct.push(model);
                }
            }
            distinct
        }),
        first_event: runs.values().next().and_then(|run| run.started_at),
        last_event: last.and_then(|run| run.ended_at),
        calls: sum_if_all_known(runs.values().map(|run| run.calls)),
        failed_calls: None,
        edits: sum_if_all_known(seen.iter().map(|seen| seen.edits)),
        checks,
        guards: None,
        guides: None,
        ended: last.and_then(|run| match (run.ended_at, run.answered) {
            (None, _) => Some(Ended::StillOpen),
            (Some(_), true) => Some(Ended::AfterAnAnswer),
            (Some(_), false) => None,
        }),
        read_from: Source::Log,
        broken_lines: None,
    }
}
