use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::ops::AddAssign;

use anyhow::Context;
use lane::{
    CHECK_STEP, CheckRunTag, NEW_TESTS_TOOL, REVIEW_STEP, SESSION_STEP, SessionCopyTag,
    SessionJobTag, StepTag, attempt_of_job, is_stack_named_tests_job, shell_join,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use wf::{JobId, Timestamp, UnitId};

use crate::spent::in_words;

const MEMORY_NOT_KEPT: &str = "memory not kept";
pub(crate) const NAMED_TESTS: &str = "named tests";
const BYTE_MINUTES_IN_A_GIB_HOUR: i128 = 60 << 30;

const RUNS: &str = "
SELECT job.id, job.tag, json_extract(job.spec, '$.command'), job.launched_at, job.ended_at,
  (SELECT sum(most) FROM job_memory WHERE job_memory.job = job.id AND minute >= ?2),
  coalesce(json_extract(job.ending, '$.asleep_ms'), 0)
FROM job
WHERE job.ended_at IS NULL OR job.ended_at >= ?1
ORDER BY job.id";

const STEP: &str = "
SELECT kind, CASE WHEN json_valid(input) THEN json_extract(input, '$.name') END
FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq = ?3";

const OFFERED: &str = "
SELECT CASE WHEN json_valid(input) THEN json_extract(input, ?2) END FROM effect WHERE id = ?1";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Work {
    Session,
    Review,
    GateCheck(String),
    SessionCheck(String),
    SessionJob(String),
    StackLanderNamedTests,
    Command(String),
}

impl Work {
    fn in_words(&self) -> String {
        match self {
            Work::Session => String::from("session"),
            Work::Review => String::from("review"),
            Work::GateCheck(name) => format!("{name} (gate check)"),
            Work::SessionCheck(name) => format!("{name} (a session's own check)"),
            Work::SessionJob(name) => format!("{name} (a session's job)"),
            Work::StackLanderNamedTests => format!("{NAMED_TESTS} (stack lander)"),
            Work::Command(command) => command.split_whitespace().collect::<Vec<_>>().join(" "),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRun {
    pub job: JobId,
    pub work: Work,
    pub unit: Option<UnitId>,
    pub still_running: bool,
    pub time_ms: i64,
    pub memory_byte_minutes: Option<i64>,
}

fn step_named(conn: &Connection, step: StepTag) -> anyhow::Result<Option<Work>> {
    let found: Option<(String, Option<String>)> = conn
        .prepare_cached(STEP)?
        .query_row(params![step.unit.0, step.attempt, step.seq], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    Ok(found.and_then(|(kind, name)| match kind.as_str() {
        SESSION_STEP => Some(Work::Session),
        REVIEW_STEP => Some(Work::Review),
        CHECK_STEP => name.map(Work::GateCheck),
        _ => None,
    }))
}

fn offered_name(
    conn: &Connection,
    effect: i64,
    list: &str,
    index: usize,
) -> anyhow::Result<Option<String>> {
    let name: Option<Option<String>> = conn
        .prepare_cached(OFFERED)?
        .query_row(params![effect, format!("$.{list}[{index}].name")], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(name.flatten())
}

pub(crate) fn work_told_by(conn: &Connection, tag: &str) -> anyhow::Result<Option<Work>> {
    if let Some(step) = StepTag::parse(tag) {
        return step_named(conn, step);
    }
    if let Some(run) = CheckRunTag::parse(tag) {
        let name = offered_name(conn, run.effect, "may_run", run.check)?;
        return Ok(name.map(Work::SessionCheck));
    }
    if let Some(job) = SessionJobTag::parse(tag) {
        let name = offered_name(conn, job.effect, "may_start", job.offered)?;
        return Ok(name.map(Work::SessionJob));
    }
    if SessionCopyTag::parse(tag).is_some() {
        return Ok(Some(Work::SessionJob(NEW_TESTS_TOOL.to_owned())));
    }
    if is_stack_named_tests_job(tag) {
        return Ok(Some(Work::StackLanderNamedTests));
    }
    Ok(None)
}

pub fn job_runs(
    conn: &Connection,
    since: Option<Timestamp>,
    now: Timestamp,
) -> anyhow::Result<Vec<JobRun>> {
    let since_ms = since.map_or(i64::MIN, Timestamp::as_millisecond);
    let since_minute = since.map_or(i64::MIN, jobs::memory_minute);
    let mut query = conn.prepare(RUNS)?;
    let mut rows = query.query(params![since_ms, since_minute])?;
    let mut runs = Vec::new();
    while let Some(row) = rows.next()? {
        let job = JobId(row.get(0)?);
        let tag: Option<String> = row.get(1)?;
        let command: String = row.get(2)?;
        let launched_at: i64 = row.get(3)?;
        let ended_at: Option<i64> = row.get(4)?;
        let told = tag
            .as_deref()
            .map(|tag| work_told_by(conn, tag))
            .transpose()?
            .flatten();
        let work = match told {
            Some(work) => work,
            None => {
                let command: Vec<String> = serde_json::from_str(&command)
                    .with_context(|| format!("job {job} has a command that is no list of words"))?;
                Work::Command(shell_join(&command))
            }
        };
        let asleep_ms: i64 = row.get(6)?;
        let until = ended_at.unwrap_or(now.as_millisecond());
        let in_the_period = until.saturating_sub(launched_at.max(since_ms));
        let awake_in_all = until.saturating_sub(launched_at).saturating_sub(asleep_ms);
        runs.push(JobRun {
            job,
            work,
            unit: tag
                .as_deref()
                .and_then(attempt_of_job)
                .map(|(unit, _)| unit),
            still_running: ended_at.is_none(),
            time_ms: in_the_period.min(awake_in_all).max(0),
            memory_byte_minutes: row.get(5)?,
        });
    }
    Ok(runs)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RankedBy {
    Time,
    Memory,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Used {
    pub runs: usize,
    pub still_running: usize,
    pub time_ms: i64,
    pub memory_byte_minutes: Option<i64>,
    pub runs_memory_not_kept: usize,
}

impl AddAssign<&JobRun> for Used {
    fn add_assign(&mut self, run: &JobRun) {
        self.runs += 1;
        self.still_running += usize::from(run.still_running);
        self.time_ms += run.time_ms;
        match run.memory_byte_minutes {
            Some(kept) => *self.memory_byte_minutes.get_or_insert(0) += kept,
            None => self.runs_memory_not_kept += 1,
        }
    }
}

impl Used {
    fn rank(&self, by: RankedBy) -> Reverse<(Option<i64>, Option<i64>)> {
        let time = Some(self.time_ms);
        Reverse(match by {
            RankedBy::Time => (time, self.memory_byte_minutes),
            RankedBy::Memory => (self.memory_byte_minutes, time),
        })
    }

    fn cells(&self) -> [String; 3] {
        let runs = match self.still_running {
            0 => self.runs.to_string(),
            running => format!("{}, {running} still running", self.runs),
        };
        let memory = match (self.memory_byte_minutes, self.runs_memory_not_kept) {
            (None, _) => String::from(MEMORY_NOT_KEPT),
            (Some(kept), 0) => gib_hours(kept),
            (Some(kept), 1) => format!("{}, {MEMORY_NOT_KEPT} for 1 run", gib_hours(kept)),
            (Some(kept), runs) => {
                format!("{}, {MEMORY_NOT_KEPT} for {runs} runs", gib_hours(kept))
            }
        };
        [in_words(self.time_ms), memory, runs]
    }
}

fn gib_hours(byte_minutes: i64) -> String {
    let hundredths = (i128::from(byte_minutes) * 100 + BYTE_MINUTES_IN_A_GIB_HOUR / 2)
        / BYTE_MINUTES_IN_A_GIB_HOUR;
    if hundredths == 0 && byte_minutes > 0 {
        return String::from("under 0.01 GiB-hours");
    }
    format!("{}.{:02} GiB-hours", hundredths / 100, hundredths % 100)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkSpent {
    #[serde(flatten)]
    pub work: Work,
    #[serde(flatten)]
    pub used: Used,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobsSpent {
    pub since: Option<Timestamp>,
    pub ranked_by: RankedBy,
    pub jobs: Vec<WorkSpent>,
}

pub fn jobs_spent(
    conn: &Connection,
    since: Option<Timestamp>,
    now: Timestamp,
    ranked_by: RankedBy,
) -> anyhow::Result<JobsSpent> {
    let mut by_work: BTreeMap<Work, Used> = BTreeMap::new();
    for run in job_runs(conn, since, now)? {
        *by_work.entry(run.work.clone()).or_default() += &run;
    }
    let mut jobs: Vec<WorkSpent> = by_work
        .into_iter()
        .map(|(work, used)| WorkSpent { work, used })
        .collect();
    jobs.sort_by_key(|spent| spent.used.rank(ranked_by));
    Ok(JobsSpent {
        since,
        ranked_by,
        jobs,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitJobsSpent {
    pub title: Option<String>,
    pub unit: UnitId,
    #[serde(flatten)]
    pub used: Used,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitsSpent {
    pub since: Option<Timestamp>,
    pub ranked_by: RankedBy,
    pub units: Vec<UnitJobsSpent>,
    pub no_unit: Used,
}

pub fn units_spent(
    conn: &Connection,
    since: Option<Timestamp>,
    now: Timestamp,
    ranked_by: RankedBy,
) -> anyhow::Result<UnitsSpent> {
    let mut by_unit: BTreeMap<UnitId, Used> = BTreeMap::new();
    let mut no_unit = Used::default();
    for run in job_runs(conn, since, now)? {
        let used = match run.unit {
            Some(unit) => by_unit.entry(unit).or_default(),
            None => &mut no_unit,
        };
        *used += &run;
    }
    let mut titles: HashMap<i64, String> = conn
        .prepare("SELECT id, title FROM unit")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut units: Vec<UnitJobsSpent> = by_unit
        .into_iter()
        .map(|(unit, used)| UnitJobsSpent {
            title: titles.remove(&unit.0),
            unit,
            used,
        })
        .collect();
    units.sort_by_key(|spent| spent.used.rank(ranked_by));
    Ok(UnitsSpent {
        since,
        ranked_by,
        units,
        no_unit,
    })
}

fn no_job_ran(since: Option<Timestamp>) -> String {
    since.map_or_else(
        || String::from("no job has run"),
        |since| format!("no job has run since {since}"),
    )
}

fn ranked_table<'a>(of: &str, rows: impl Iterator<Item = (&'a Used, String)>) -> String {
    let header = ["TIME", "MEMORY", "RUNS", of].map(String::from);
    let rows: Vec<[String; 4]> = std::iter::once(header)
        .chain(rows.map(|(used, name)| {
            let [time, memory, runs] = used.cells();
            [time, memory, runs, name]
        }))
        .collect();
    wf::table(&rows)
}

impl JobsSpent {
    pub fn human(&self) -> String {
        if self.jobs.is_empty() {
            return no_job_ran(self.since);
        }
        ranked_table(
            "JOB",
            self.jobs
                .iter()
                .map(|spent| (&spent.used, spent.work.in_words())),
        )
    }
}

impl UnitsSpent {
    pub fn human(&self) -> String {
        let mut said = Vec::new();
        if !self.units.is_empty() {
            said.push(ranked_table(
                "UNIT",
                self.units.iter().map(|spent| {
                    let title = spent.title.as_deref().unwrap_or("no unit in the store");
                    (&spent.used, format!("{title} (unit {})", spent.unit))
                }),
            ));
        }
        if self.no_unit.runs > 0 {
            let [time, memory, runs] = self.no_unit.cells();
            said.push(format!(
                "Jobs whose tag names no unit: {time}, {memory}, runs: {runs}"
            ));
        }
        if said.is_empty() {
            return no_job_ran(self.since);
        }
        said.join("\n\n")
    }
}
