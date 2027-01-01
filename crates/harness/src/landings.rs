use std::cmp::Ordering;

use lane::{
    BASE_SYNC_STEP, MERGED_ALREADY_STEP, PULL_REQUEST_MERGE_STEP, PULL_REQUEST_PUSH_STEP,
    RESOLVE_STEP, REVIEW_STEP,
};
use rusqlite::{Connection, named_params};
use serde::Serialize;
use store::Store;
use tracker::{
    GATE_BASE_STEP, PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP, PULL_REQUEST_SYNC_STEP, WAIT_STEP,
};
use wf::anyhow::{Context, Result};
use wf::clap::{Arg, ArgMatches, Command};
use wf::{Cause, Factory, Hand, SignedDuration, Timestamp, UnitId, Value};

use crate::gate_time;

const TREND_OF: usize = 10;

pub fn register(factory: Factory) -> Factory {
    factory.command(
        Command::new("landings")
            .about("Show the sessions, gate runs and base merges each landed pull request took")
            .arg(
                Arg::new("since")
                    .long("since")
                    .value_name("DURATION")
                    .value_parser(wf::parse_report_window)
                    .help("Only changes that landed this recently, such as 2h or 7d, with all their attempts"),
            )
            .after_help("Sessions include reviews. Gate runs count the unit's gate checks, excluding reused passes and checks of the base for comparison. A pass is wasted if it ran on a different commit from the last recorded pull request head at merge. OPEN TO MERGE starts at the first recorded opening of that pull request.\n\nGATE TIME is how long the passing gate run on the merged head took, without its wait for room. A step that took an earlier pass shows the run that pass came from. The gate time trend compares the last ten landed changes that have a gate time with the ten before, regardless of --since, and shows once there are twenty. The scheduled function gate-time fails when recent gate runs come near the time limit.\n\nClean merges include conflicts the factory resolved without a session. A single merge can take several conflict sessions. The list after the average includes all units currently stuck because the base kept moving, or because conflict rounds or moved base rounds ran out, regardless of --since."),
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    let since = matches
        .get_one::<SignedDuration>("since")
        .map(|ago| {
            hand.now()
                .checked_sub(*ago)
                .with_context(|| format!("--since {ago} reaches before any time wf can name"))
        })
        .transpose()?;
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let snapshot = store.sql()?.unchecked_transaction()?;
    let report = Report::read(&snapshot, since)?;
    drop(snapshot);
    hand.show(&report.human(), &serde_json::to_value(&report)?)
}

#[derive(Serialize)]
struct Report {
    since: Option<Timestamp>,
    landed: Vec<Landing>,
    gate_time_trend: Option<Trend>,
    wasted_gate_runs_per_landed_change: Option<f64>,
    stuck: Vec<Stuck>,
}

#[derive(Serialize)]
struct Trend {
    last_ten_median_ms: i64,
    ten_before_median_ms: i64,
}

impl Trend {
    fn of(newest_first: &[Landing]) -> Option<Self> {
        let times: Vec<SignedDuration> = newest_first
            .iter()
            .filter_map(Landing::gate_time)
            .take(2 * TREND_OF)
            .collect();
        let (last, before) = times.split_at_checked(TREND_OF)?;
        if before.len() < TREND_OF {
            return None;
        }
        Some(Self {
            last_ten_median_ms: ms(gate_time::median(last)?),
            ten_before_median_ms: ms(gate_time::median(before)?),
        })
    }

    fn human(&self) -> String {
        let [last, before] =
            [self.last_ten_median_ms, self.ten_before_median_ms].map(SignedDuration::from_millis);
        let change = match last.cmp(&before) {
            Ordering::Greater => format!("{} slower than", gate_time::in_words(last - before)),
            Ordering::Less => format!("{} faster than", gate_time::in_words(before - last)),
            Ordering::Equal => String::from("the same as"),
        };
        format!(
            "Median gate time of the last {TREND_OF} landed changes  {}, {change} the {TREND_OF} before ({})",
            gate_time::in_words(last),
            gate_time::in_words(before)
        )
    }
}

fn ms(took: SignedDuration) -> i64 {
    i64::try_from(took.as_millis()).unwrap_or(i64::MAX)
}

#[derive(Serialize)]
struct Stuck {
    title: String,
    unit: UnitId,
    cause: Cause,
}

#[derive(Serialize)]
pub struct Landing {
    #[serde(skip)]
    landed_at: i64,
    title: String,
    unit: UnitId,
    sessions: usize,
    gate_runs: usize,
    wasted_gate_runs: usize,
    gate_time_ms: Option<i64>,
    base_merges: usize,
    clean_merges: usize,
    merges_by_session: usize,
    conflict_sessions: usize,
    open_to_merge_ms: Option<i64>,
}

pub fn latest(conn: &Connection, at_most: u32) -> Result<Vec<Landing>> {
    landings(conn, Some(at_most))
}

fn landings(conn: &Connection, at_most: Option<u32>) -> Result<Vec<Landing>> {
    let mut query = conn.prepare(
        "SELECT unit.title, landed.unit, landed.id, landed.attempt, landed.ended_at,
                json_extract(landed.input, '$.number')
         FROM effect AS landed JOIN unit ON unit.id = landed.unit
         WHERE landed.id IN (
             SELECT min(id) FROM effect WHERE kind = ?1 AND result IS NOT NULL GROUP BY unit
         )
         ORDER BY landed.ended_at DESC, landed.unit
         LIMIT coalesce(?2, -1)",
    )?;
    let mut rows = query.query((PULL_REQUEST_LANDED_STEP, at_most))?;
    let mut landed = Vec::new();
    let gate = crate::check().name;
    while let Some(row) = rows.next()? {
        let unit = UnitId(row.get(1)?);
        let landed_step = row.get(2)?;
        let steps = steps(conn, unit, landed_step, &gate)?;
        let head = merged_head(&steps, row.get(3)?);
        let gate_time = match head {
            Some(head) => gate_time::of_the_pass_on(conn, unit, head, landed_step)?,
            None => None,
        };
        landed.push(Landing {
            gate_time_ms: gate_time.map(ms),
            ..Landing::of(row.get(0)?, unit, head, row.get(4)?, row.get(5)?, &steps)
        });
    }
    Ok(landed)
}

fn merged_head(steps: &[Step], attempt: u32) -> Option<&str> {
    steps
        .iter()
        .rev()
        .filter(|step| step.attempt == attempt)
        .find_map(Step::head)
}

impl Report {
    fn read(conn: &Connection, since: Option<Timestamp>) -> Result<Self> {
        let mut landed = landings(conn, None)?;
        let gate_time_trend = Trend::of(&landed);
        landed.retain(|change| since.is_none_or(|at| change.landed_at >= at.as_millisecond()));
        let wasted: usize = landed.iter().map(|change| change.wasted_gate_runs).sum();
        let stuck = tracker::stuck_units(conn)?
            .into_iter()
            .filter(|stuck| {
                matches!(
                    stuck.cause,
                    Cause::BaseKeptMoving | Cause::ConflictRounds | Cause::MovedBaseRounds
                )
            })
            .map(|stuck| Stuck {
                title: stuck.title,
                unit: stuck.unit,
                cause: stuck.cause,
            })
            .collect();
        Ok(Self {
            since,
            gate_time_trend,
            wasted_gate_runs_per_landed_change: (!landed.is_empty())
                .then_some(wasted as f64 / landed.len() as f64),
            landed,
            stuck,
        })
    }

    fn human(&self) -> String {
        let mut table = vec![
            [
                "UNIT",
                "SESSIONS",
                "GATE RUNS",
                "WASTED",
                "GATE TIME",
                "BASE MERGES",
                "CLEAN",
                "BY SESSION",
                "CONFLICT SESSIONS",
                "OPEN TO MERGE",
            ]
            .map(String::from),
        ];
        for change in &self.landed {
            table.push([
                change.name(),
                change.sessions.to_string(),
                change.gate_runs.to_string(),
                change.wasted_gate_runs.to_string(),
                change
                    .gate_time()
                    .map_or_else(|| String::from("unknown"), gate_time::in_words),
                change.base_merges.to_string(),
                change.clean_merges.to_string(),
                change.merges_by_session.to_string(),
                change.conflict_sessions.to_string(),
                change.open_to_merge_ms.map_or_else(
                    || String::from("unknown"),
                    |ms| format!("{:#}", SignedDuration::from_millis(ms)),
                ),
            ]);
        }
        let mut lines = match self.wasted_gate_runs_per_landed_change {
            Some(average) => vec![
                wf::table(&table),
                format!("Wasted gate runs per landed change  {average:.2}"),
            ],
            None => vec![String::from("No pull requests landed.")],
        };
        lines.extend(self.gate_time_trend.as_ref().map(Trend::human));
        if !self.stuck.is_empty() {
            lines.push(String::from("Stuck on a moving base"));
            for stuck in &self.stuck {
                lines.push(format!(
                    "{} (unit {})  {}",
                    stuck.title, stuck.unit, stuck.cause
                ));
            }
        }
        lines.join("\n")
    }
}

struct Step {
    attempt: u32,
    kind: String,
    ended_at: i64,
    input: Value,
    result: Value,
}

fn steps(conn: &Connection, unit: UnitId, landed: i64, gate: &str) -> Result<Vec<Step>> {
    let mut query = conn.prepare_cached(
        "SELECT e.attempt, e.kind, e.ended_at,
                CASE WHEN e.kind IN ('session', :review) THEN '{}' ELSE e.input END,
                CASE e.kind WHEN :review THEN '{}'
                    WHEN 'session' THEN json_object('said', json_extract(e.result, '$.said'))
                    WHEN 'check' THEN json_object('verdict', c.verdict)
                    ELSE e.result END
         FROM effect AS e LEFT JOIN check_run AS c ON c.effect = e.id
         WHERE e.unit = :unit AND e.id < :landed AND e.result IS NOT NULL
           AND (e.kind IN ('session', :review, :opened, :sync, :base, :resolve, :push,
                           :merge, :already, :wait, :compare)
                OR (c.check_name = :gate AND c.reused_from IS NULL AND c.reused_session_run IS NULL))
         ORDER BY e.attempt, e.seq",
    )?;
    let mut rows = query.query(named_params! {
        ":unit": unit.0,
        ":landed": landed,
        ":review": REVIEW_STEP,
        ":opened": PULL_REQUEST_STEP,
        ":sync": PULL_REQUEST_SYNC_STEP,
        ":base": BASE_SYNC_STEP,
        ":resolve": RESOLVE_STEP,
        ":push": PULL_REQUEST_PUSH_STEP,
        ":merge": PULL_REQUEST_MERGE_STEP,
        ":already": MERGED_ALREADY_STEP,
        ":wait": WAIT_STEP,
        ":compare": GATE_BASE_STEP,
        ":gate": gate,
    })?;
    let mut steps = Vec::new();
    while let Some(row) = rows.next()? {
        steps.push(Step {
            attempt: row.get(0)?,
            kind: row.get(1)?,
            ended_at: row.get(2)?,
            input: serde_json::from_str(row.get_ref(3)?.as_str()?)?,
            result: serde_json::from_str(row.get_ref(4)?.as_str()?)?,
        });
    }
    Ok(steps)
}

impl Step {
    fn head(&self) -> Option<&str> {
        match self.kind.as_str() {
            PULL_REQUEST_MERGE_STEP | MERGED_ALREADY_STEP => self.input["head"].as_str(),
            PULL_REQUEST_PUSH_STEP => self.result["head"].as_str(),
            PULL_REQUEST_STEP => self.result["head"]
                .as_str()
                .or(self.input["commit"].as_str()),
            WAIT_STEP => {
                let probe = &self.input["on"][0]["probe"];
                match probe["name"].as_str()? {
                    lane::PR_PROBE | lane::OWNER_PR_PROBE | lane::STACK_LANDER_PR_PROBE => {
                        lane::parse_pr_arg(probe["arg"].as_str()?)
                            .ok()
                            .map(|(_, head)| head)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn conflicted(&self) -> bool {
        self.result["conflicted"]
            .as_array()
            .is_some_and(|files| !files.is_empty())
    }
}

impl Landing {
    pub fn name(&self) -> String {
        format!("{} (unit {})", self.title, self.unit)
    }

    pub fn gate_time(&self) -> Option<SignedDuration> {
        self.gate_time_ms.map(SignedDuration::from_millis)
    }

    fn of(
        title: String,
        unit: UnitId,
        head: Option<&str>,
        merged_at: i64,
        number: Option<i64>,
        steps: &[Step],
    ) -> Self {
        let opened = steps.iter().find(|step| {
            step.kind == PULL_REQUEST_STEP && step.result["number"].as_i64() == number
        });
        let mut change = Self {
            landed_at: merged_at,
            title,
            unit,
            sessions: 0,
            gate_runs: 0,
            wasted_gate_runs: 0,
            gate_time_ms: None,
            base_merges: 0,
            clean_merges: 0,
            merges_by_session: 0,
            conflict_sessions: 0,
            open_to_merge_ms: opened.map(|step| merged_at - step.ended_at),
        };
        for (i, step) in steps.iter().enumerate() {
            match step.kind.as_str() {
                "session" | REVIEW_STEP => change.sessions += 1,
                "check"
                    if steps[..i].last().is_some_and(|previous| {
                        previous.kind == GATE_BASE_STEP
                            && previous.attempt == step.attempt
                            && previous.result["base"] == step.input["commit"]
                    }) =>
                {
                    continue;
                }
                "check" => {
                    change.gate_runs += 1;
                    if step.result["verdict"] == "pass"
                        && let (Some(merged), Some(checked)) = (head, step.input["commit"].as_str())
                        && checked != merged
                    {
                        change.wasted_gate_runs += 1;
                    }
                }
                BASE_SYNC_STEP => change.count_sync(step, &[]),
                PULL_REQUEST_SYNC_STEP if step.input["merge_base_branch"] == true => {
                    change.count_sync(step, &steps[i + 1..]);
                }
                _ => {}
            }
        }
        change.base_merges = change.clean_merges + change.merges_by_session;
        change
    }

    fn count_sync(&mut self, sync: &Step, following: &[Step]) {
        let (settled, rest) = match following.split_first() {
            Some((resolver, rest))
                if resolver.attempt == sync.attempt && resolver.kind == RESOLVE_STEP =>
            {
                (resolver, rest)
            }
            _ => (sync, following),
        };
        if !settled.conflicted() {
            if let (Some(before), Some(after)) =
                (sync.input["head"].as_str(), settled.result["head"].as_str())
                && before != after
            {
                self.clean_merges += 1;
            }
            return;
        }
        for step in rest.iter().take_while(|step| step.attempt == sync.attempt) {
            match step.kind.as_str() {
                WAIT_STEP => continue,
                "session" => {
                    self.conflict_sessions += 1;
                    if step.result["said"] == "done" {
                        self.merges_by_session += 1;
                        break;
                    }
                }
                _ => break,
            }
        }
    }
}
