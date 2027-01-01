use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

use anyhow::Context;
use jobs::{Ended, Ending, JobId, stopped_past_limit};
use lane::{CHECK_STEP, STACK_GATE_TAG, shell_join};
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::Value;
use tracker::{Load, LoadOver, LoadReading, load_over};
use wf::{SignedDuration, Timestamp, UnitId};

use crate::calls::StateLog;
use crate::lanes_spent::lanes_spent;
use crate::spent::in_words;
use crate::spent_jobs::{NAMED_TESTS, Work, work_told_by};

pub const MIN_WHOLE_RUNS: usize = 3;
const NOT_KNOWN: &str = "not known";
const NO_LOAD_READ: &str =
    "since no keeper of a run here read it (it does every minute while a run is open)";
const NONE_LANDED: &str = "none landed";
const MS_IN_AN_HOUR: f64 = 3_600_000.0;
const NS_IN_A_MS: u64 = 1_000_000;

const ENDED: &str = "
SELECT id, tag, json_extract(spec, '$.command'), launched_at, ended_at, ending FROM job
WHERE tag IS NOT NULL AND ended_at >= ?1 AND ended_at < ?2 ORDER BY id";

const GATE_CHECKS: &str = "
SELECT DISTINCT json_extract(input, '$.name') FROM effect
WHERE kind = ?1 AND json_valid(input) AND json_extract(input, '$.name') IS NOT NULL";

const HANDED_TO_THE_LANDER: &str = "SELECT unit, MIN(handed_at) FROM candidate GROUP BY unit";

const FIRST_KEPT: &str = "
SELECT MIN(at) FROM (SELECT MIN(created_at) AS at FROM unit UNION ALL SELECT MIN(at) FROM transition)";

const FIRST_LOGGED: &str = "
SELECT name, json_extract(fields, '$.unit'), MIN(at) FROM event
WHERE name IN ('fence.ready_for_review', 'pull_request.merged') GROUP BY 1, 2";

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Both<T> {
    pub since: T,
    pub before: T,
}

impl<T> Both<T> {
    fn map<'a, U>(&'a self, of: impl Fn(&'a T) -> U) -> Both<U> {
        Both {
            since: of(&self.since),
            before: of(&self.before),
        }
    }

    fn row(&self, figure: String, cell: impl Fn(&T) -> String) -> [String; 3] {
        [figure, cell(&self.since), cell(&self.before)]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PeriodTrend {
    pub from: Timestamp,
    pub until: Timestamp,
    pub landed: Option<usize>,
    pub landed_per_hour: Option<f64>,
    pub landed_with_a_known_finish: usize,
    pub finished_to_landed_ms: Option<i64>,
    pub idle_or_held_back: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "run_by", content = "check", rename_all = "snake_case")]
pub enum FullCheck {
    Gate(String),
    Session(String),
    StackLander(String),
}

impl FullCheck {
    fn in_words(&self) -> String {
        match self {
            FullCheck::Gate(name) => format!("{name} (gate check)"),
            FullCheck::Session(name) => format!("{name} (a session's own run)"),
            FullCheck::StackLander(command) => format!("{command} (stack lander)"),
        }
    }

    fn work_repeated(&self) -> CheckOfAChange {
        match self {
            FullCheck::Gate(name) | FullCheck::Session(name) => {
                CheckOfAChange::GateOrSession(name.clone())
            }
            FullCheck::StackLander(command) => CheckOfAChange::StackLander(command.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "run_by", content = "check", rename_all = "snake_case")]
pub enum CheckOfAChange {
    GateOrSession(String),
    StackLander(String),
}

impl CheckOfAChange {
    fn in_words(&self) -> String {
        match self {
            CheckOfAChange::GateOrSession(name) => format!("{name} (gate and sessions)"),
            CheckOfAChange::StackLander(command) => format!("{command} (stack lander)"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CheckRuns {
    pub runs: usize,
    pub whole: usize,
    pub stopped_at_limit: usize,
    pub whole_with_known_cpu: usize,
    pub median_cpu_ms: Option<i64>,
    pub median_clock_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckTrend {
    #[serde(flatten)]
    pub check: FullCheck,
    #[serde(flatten)]
    pub runs: Both<CheckRuns>,
}

impl CheckTrend {
    fn compares(&self) -> bool {
        self.runs.since.whole >= MIN_WHOLE_RUNS && self.runs.before.whole >= MIN_WHOLE_RUNS
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunsPerChange {
    #[serde(flatten)]
    pub check: CheckOfAChange,
    #[serde(flatten)]
    pub per_landed_change: Both<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trend {
    pub load: LastHour,
    pub periods: Both<PeriodTrend>,
    pub checks: Vec<CheckTrend>,
    pub runs_per_landed_change: Vec<RunsPerChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "machine", rename_all = "snake_case")]
pub enum LastHour {
    Known(LoadOver),
    Unknown { why: String },
}

impl LastHour {
    fn read(conn: &Connection, now: Timestamp) -> anyhow::Result<LastHour> {
        let mut readings = tracker::load_readings(conn)?;
        readings.retain(|reading| {
            reading.at <= now && now.duration_since(reading.at) <= tracker::LOAD_SHOWN_OVER
        });
        Ok(match (load_over(&readings, now), readings.pop()) {
            (
                _,
                Some(LoadReading {
                    load: Load::Unknown { why },
                    ..
                }),
            ) => LastHour::Unknown { why },
            (Some(over), _) => LastHour::Known(over),
            (None, _) => LastHour::Unknown {
                why: String::from(NO_LOAD_READ),
            },
        })
    }

    fn in_words(&self) -> String {
        let said = match self {
            LastHour::Known(over) => format!(
                "{:.1} on average and {:.1} at most, on {} threads",
                over.average, over.highest, over.threads
            ),
            LastHour::Unknown { why } => format!("{NOT_KNOWN}, {why}"),
        };
        format!("load over the last hour: {said}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunEnd {
    Passed,
    StoppedAtLimit,
    ExitedFailing,
    CutShort,
}

impl RunEnd {
    fn of(conn: &Connection, job: JobId, ending: Option<&Ending>) -> anyhow::Result<RunEnd> {
        if ending.is_some_and(Ending::succeeded) {
            return Ok(RunEnd::Passed);
        }
        if stopped_past_limit(conn, job)?.is_some() {
            return Ok(RunEnd::StoppedAtLimit);
        }
        Ok(match ending.map(|ending| &ending.ended) {
            Some(Ended::Exited { .. }) => RunEnd::ExitedFailing,
            _ => RunEnd::CutShort,
        })
    }
}

#[derive(Debug)]
struct RunTook {
    end: RunEnd,
    clock_ms: i64,
    cpu_ms: Option<i64>,
}

impl RunTook {
    fn is_whole(&self, cheapest_pass_cpu_ms: Option<i64>) -> bool {
        match self.end {
            RunEnd::Passed | RunEnd::StoppedAtLimit => true,
            RunEnd::ExitedFailing => self
                .cpu_ms
                .zip(cheapest_pass_cpu_ms)
                .is_some_and(|(used, cheapest)| used >= cheapest),
            RunEnd::CutShort => false,
        }
    }
}

fn cheapest_pass_cpu_ms<'a>(runs: impl IntoIterator<Item = &'a RunTook>) -> Option<i64> {
    runs.into_iter()
        .filter(|run| run.end == RunEnd::Passed)
        .filter_map(|run| run.cpu_ms)
        .min()
}

fn figures(runs: &[RunTook], cheapest_pass_cpu_ms: Option<i64>) -> CheckRuns {
    let whole: Vec<&RunTook> = runs
        .iter()
        .filter(|run| run.is_whole(cheapest_pass_cpu_ms))
        .collect();
    let compared = |figures: Vec<i64>| {
        (figures.len() >= MIN_WHOLE_RUNS)
            .then(|| median(figures))
            .flatten()
    };
    let cpu_ms: Vec<i64> = whole.iter().filter_map(|run| run.cpu_ms).collect();
    CheckRuns {
        runs: runs.len(),
        whole: whole.len(),
        stopped_at_limit: whole
            .iter()
            .filter(|run| run.end == RunEnd::StoppedAtLimit)
            .count(),
        whole_with_known_cpu: cpu_ms.len(),
        median_cpu_ms: compared(cpu_ms),
        median_clock_ms: compared(whole.iter().map(|run| run.clock_ms).collect()),
    }
}

pub(crate) fn median(mut figures: Vec<i64>) -> Option<i64> {
    figures.sort_unstable();
    let upper = figures.get(figures.len() / 2)?;
    let lower = figures.get(figures.len().saturating_sub(1) / 2)?;
    Some(lower + (upper - lower) / 2)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "counts of runs and milliseconds of a period stay far below 2^52"
)]
fn share(part: i64, whole: i64) -> Option<f64> {
    (whole > 0).then_some(part as f64 / whole as f64)
}

fn count(figure: usize) -> i64 {
    i64::try_from(figure).unwrap_or(i64::MAX)
}

fn full_check(
    conn: &Connection,
    gate_checks: &BTreeSet<String>,
    job: i64,
    tag: &str,
    command: &str,
) -> anyhow::Result<Option<FullCheck>> {
    Ok(match work_told_by(conn, tag)? {
        Some(Work::GateCheck(name)) => Some(FullCheck::Gate(name)),
        Some(Work::SessionCheck(name)) if gate_checks.contains(&name) => {
            Some(FullCheck::Session(name))
        }
        Some(Work::StackLanderNamedTests) => {
            Some(FullCheck::StackLander(String::from(NAMED_TESTS)))
        }
        None if tag.starts_with(STACK_GATE_TAG) => {
            let command: Vec<String> = serde_json::from_str(command)
                .with_context(|| format!("job {job} has a command that is no list of words"))?;
            Some(FullCheck::StackLander(shell_join(&command)))
        }
        _ => None,
    })
}

fn checks_ended(
    conn: &Connection,
    gate_checks: &BTreeSet<String>,
    period: &Range<Timestamp>,
) -> anyhow::Result<BTreeMap<FullCheck, Vec<RunTook>>> {
    let mut query = conn.prepare(ENDED)?;
    let mut rows = query.query(params![
        period.start.as_millisecond(),
        period.end.as_millisecond()
    ])?;
    let mut found: BTreeMap<FullCheck, Vec<RunTook>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let job: i64 = row.get(0)?;
        let tag: String = row.get(1)?;
        let command: String = row.get(2)?;
        let Some(check) = full_check(conn, gate_checks, job, &tag, &command)? else {
            continue;
        };
        let (launched_at, ended_at): (i64, i64) = (row.get(3)?, row.get(4)?);
        let ending: Option<Ending> = row
            .get::<_, Option<String>>(5)?
            .map(|ending| serde_json::from_str(&ending))
            .transpose()
            .with_context(|| format!("job {job} has an ending wf cannot read"))?;
        let asleep_ms = ending
            .as_ref()
            .and_then(|ending| ending.asleep_ms)
            .map_or(Ok(0), i64::try_from)?;
        found.entry(check).or_default().push(RunTook {
            end: RunEnd::of(conn, JobId(job), ending.as_ref())?,
            clock_ms: (ended_at - launched_at - asleep_ms).max(0),
            cpu_ms: ending
                .and_then(|ending| ending.cpu_ns)
                .map(|cpu_ns| i64::try_from(cpu_ns / NS_IN_A_MS))
                .transpose()?,
        });
    }
    Ok(found)
}

struct Landing {
    at: i64,
    finished_at: Option<i64>,
}

fn landings(log: &StateLog, conn: &Connection, since: Timestamp) -> anyhow::Result<Vec<Landing>> {
    let mut handed: HashMap<UnitId, i64> = conn
        .prepare(HANDED_TO_THE_LANDER)?
        .query_map([], |row| Ok((UnitId(row.get(0)?), row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut merged: HashMap<UnitId, i64> = HashMap::new();
    for row in &log.reader.query(FIRST_LOGGED)?.rows {
        let [Value::String(name), unit, at] = row.as_slice() else {
            anyhow::bail!(
                "a hand-over or a merge in the log is {row:?}, not a name, a unit and a time"
            );
        };
        let (Some(unit), Some(at)) = (unit.as_i64(), at.as_i64()) else {
            anyhow::bail!("{name} in the log names no unit or no time: {row:?}");
        };
        let (unit, at) = (UnitId(unit), at.div_euclid(1000));
        if name == "pull_request.merged" {
            merged.insert(unit, at);
        } else {
            handed
                .entry(unit)
                .and_modify(|first| *first = at.min(*first))
                .or_insert(at);
        }
    }
    Ok(tracker::landed_since(conn, since)?
        .into_iter()
        .map(|landed| {
            let at = merged
                .get(&landed.unit)
                .copied()
                .unwrap_or_else(|| landed.at.as_millisecond());
            Landing {
                at,
                finished_at: handed.get(&landed.unit).copied().filter(|from| *from <= at),
            }
        })
        .collect())
}

fn period_trend(
    log: &StateLog,
    conn: &Connection,
    landings: &[Landing],
    first_kept: Option<i64>,
    period: &Range<Timestamp>,
    is_alive: &dyn Fn(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<PeriodTrend> {
    let (from, until) = (period.start.as_millisecond(), period.end.as_millisecond());
    let landed: Vec<&Landing> = landings
        .iter()
        .filter(|landing| (from..until).contains(&landing.at))
        .collect();
    let on_record_ms = first_kept
        .map(|first| until - first.max(from))
        .filter(|kept| *kept > 0);
    let waited: Vec<i64> = landed
        .iter()
        .filter_map(|landing| Some(landing.at - landing.finished_at?))
        .collect();
    let lanes = lanes_spent(log, conn, period.start, period.end, is_alive)?.parts;
    Ok(PeriodTrend {
        from: period.start,
        until: period.end,
        landed: on_record_ms.map(|_| landed.len()),
        landed_per_hour: on_record_ms
            .and_then(|kept| share(count(landed.len()), kept))
            .map(|per_ms| per_ms * MS_IN_AN_HOUR),
        landed_with_a_known_finish: waited.len(),
        finished_to_landed_ms: median(waited),
        idle_or_held_back: share(lanes.idle_or_held_back_ms(), lanes.running_ms()),
    })
}

pub fn trend(
    log: &StateLog,
    conn: &Connection,
    since: SignedDuration,
    before: SignedDuration,
    now: Timestamp,
    is_alive: &dyn Fn(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<Trend> {
    let split = now
        .checked_sub(since)
        .with_context(|| format!("--since {since} reaches before any time wf can name"))?;
    let from = split
        .checked_sub(before)
        .with_context(|| format!("--before {before} reaches before any time wf can name"))?;
    let split_in = Both {
        since: split..now,
        before: from..split,
    };
    let landings = landings(log, conn, from)?;
    let first_kept: Option<i64> = conn.query_row(FIRST_KEPT, [], |row| row.get(0))?;
    let of = |period| period_trend(log, conn, &landings, first_kept, period, is_alive);
    let periods = Both {
        since: of(&split_in.since)?,
        before: of(&split_in.before)?,
    };
    let gate_checks: BTreeSet<String> = conn
        .prepare(GATE_CHECKS)?
        .query_map(params![CHECK_STEP], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let ran = Both {
        since: checks_ended(conn, &gate_checks, &split_in.since)?,
        before: checks_ended(conn, &gate_checks, &split_in.before)?,
    };
    let known: BTreeSet<&FullCheck> = ran.since.keys().chain(ran.before.keys()).collect();
    let mut checks: Vec<CheckTrend> = known
        .into_iter()
        .map(|check| {
            let runs = ran.map(|ran| ran.get(check).map_or(&[][..], Vec::as_slice));
            let cheapest = cheapest_pass_cpu_ms(runs.since.iter().chain(runs.before));
            CheckTrend {
                check: check.clone(),
                runs: runs.map(|runs| figures(runs, cheapest)),
            }
        })
        .collect();
    checks.sort_by_key(|trend| {
        let most = trend
            .runs
            .since
            .median_cpu_ms
            .max(trend.runs.before.median_cpu_ms);
        std::cmp::Reverse(most)
    });
    Ok(Trend {
        load: LastHour::read(conn, now)?,
        runs_per_landed_change: runs_per_landed_change(&periods, &checks),
        periods,
        checks,
    })
}

fn runs_per_landed_change(
    periods: &Both<PeriodTrend>,
    checks: &[CheckTrend],
) -> Vec<RunsPerChange> {
    let mut runs: BTreeMap<CheckOfAChange, Both<usize>> = BTreeMap::new();
    for trend in checks {
        let sum = runs.entry(trend.check.work_repeated()).or_insert(Both {
            since: 0,
            before: 0,
        });
        sum.since += trend.runs.since.runs;
        sum.before += trend.runs.before.runs;
    }
    let per_change = |runs: usize, period: &PeriodTrend| {
        period
            .landed
            .and_then(|landed| share(count(runs), count(landed)))
    };
    runs.into_iter()
        .map(|(check, runs)| RunsPerChange {
            check,
            per_landed_change: Both {
                since: per_change(runs.since, &periods.since),
                before: per_change(runs.before, &periods.before),
            },
        })
        .collect()
}

impl PeriodTrend {
    fn length(&self) -> String {
        in_words(self.until.as_millisecond() - self.from.as_millisecond())
    }

    fn landed_cell(&self) -> String {
        match (self.landed, self.landed_per_hour) {
            (Some(0), _) => String::from(NONE_LANDED),
            (Some(landed), Some(per_hour)) => format!("{per_hour:.2} ({landed} landed)"),
            _ => String::from(NOT_KNOWN),
        }
    }

    fn finished_to_landed_cell(&self) -> String {
        let landed = self.landed.unwrap_or_default();
        match self.finished_to_landed_ms {
            Some(median) if self.landed_with_a_known_finish == landed => in_words(median),
            Some(median) => format!(
                "{} (known for {} of {landed})",
                in_words(median),
                self.landed_with_a_known_finish
            ),
            None if landed > 0 => format!("{NOT_KNOWN}, no hand-over on record"),
            None => String::from(NOT_KNOWN),
        }
    }

    fn lanes_cell(&self) -> String {
        self.idle_or_held_back.map_or_else(
            || format!("{NOT_KNOWN}, no lane ran"),
            |share| format!("{:.0}%", share * 100.0),
        )
    }
}

fn time_cell(ms: Option<i64>) -> String {
    match ms {
        None => String::from(NOT_KNOWN),
        Some(1..1000) => String::from("under 1s"),
        Some(ms) => in_words(ms),
    }
}

impl CheckRuns {
    fn cpu_cell(&self) -> String {
        self.cell(self.median_cpu_ms, self.whole_with_known_cpu)
    }

    fn clock_cell(&self) -> String {
        self.cell(self.median_clock_ms, self.whole)
    }

    fn cell(&self, median: Option<i64>, known: usize) -> String {
        let time = time_cell(median);
        if median.is_none() {
            return time;
        }
        let mut notes = Vec::new();
        if self.stopped_at_limit > 0 {
            notes.push(format!(
                "{} of {} stopped at the time limit",
                self.stopped_at_limit, self.whole
            ));
        }
        if known < self.whole {
            notes.push(format!("known for {known} of {}", self.whole));
        }
        let at_least = if self.stopped_at_limit > 0 {
            "at least "
        } else {
            ""
        };
        if notes.is_empty() {
            return time;
        }
        format!("{at_least}{time} ({})", notes.join(", "))
    }
}

impl Trend {
    pub fn human(&self) -> String {
        let mut rows = vec![
            [
                String::from("FIGURE"),
                format!("LAST {}", self.periods.since.length()),
                format!("THE {} BEFORE", self.periods.before.length()),
            ],
            self.periods.row(
                String::from("changes landed per hour"),
                PeriodTrend::landed_cell,
            ),
            self.periods.row(
                String::from("finished to landed, median"),
                PeriodTrend::finished_to_landed_cell,
            ),
        ];
        let (compared, too_few): (Vec<&CheckTrend>, Vec<&CheckTrend>) =
            self.checks.iter().partition(|trend| trend.compares());
        for trend in compared {
            let check = trend.check.in_words();
            rows.push(trend.runs.row(
                format!("{check}, processor time, median"),
                CheckRuns::cpu_cell,
            ));
            rows.push(trend.runs.row(
                format!("{check}, time on the clock, median"),
                CheckRuns::clock_cell,
            ));
        }
        for repeated in &self.runs_per_landed_change {
            rows.push(repeated.per_landed_change.row(
                format!("{}, runs per landed change", repeated.check.in_words()),
                |runs| runs.map_or_else(|| String::from(NOT_KNOWN), |runs| format!("{runs:.2}")),
            ));
        }
        rows.push(self.periods.row(
            String::from("lane time idle or held back"),
            PeriodTrend::lanes_cell,
        ));
        let table = format!("{}\n{}", wf::table(&rows), self.load.in_words());
        if too_few.is_empty() {
            return table;
        }
        let too_few: Vec<String> = too_few.iter().map(|trend| trend.check.in_words()).collect();
        format!(
            "{table}\nNo median, with fewer than {MIN_WHOLE_RUNS} whole runs in one of the periods: {}",
            too_few.join(", ")
        )
    }
}
