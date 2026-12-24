use jiff::Timestamp;
use jobs::{JobId, load_job};
use os::Os;
use rusqlite::params;
use store::Store;
use tracker::{CheckVerdict, Tracker, UnitId, VerdictRun};

use crate::check::{Judged, RunCheck, limit_ms, memory_cap, verdict_of};
use crate::git::Git;
use crate::since_pass::stack_gate_runs;
use crate::tools::ended_job;
use crate::{DEFAULT_GIT_LIMIT, Error, ToGate};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlierPass {
    pub unit: Option<UnitId>,
    pub job: Option<JobId>,
    pub at: Timestamp,
}

impl EarlierPass {
    pub(crate) fn in_words(&self) -> String {
        let by = self.unit.map_or_else(
            || String::from("in a session with no unit"),
            |unit| format!("for unit {unit}"),
        );
        let job = self
            .job
            .map_or_else(String::new, |job| format!(", as job {job}"));
        format!(
            "it already passed on exactly these files, {by} at {}{job}",
            self.at
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RanBy {
    Step,
    Session {
        time_limit_ms: i64,
        memory_max: Option<i64>,
    },
}

impl RanBy {
    fn in_a_session_no_looser_than(self, gate: &RunCheck) -> bool {
        match self {
            RanBy::Step => false,
            RanBy::Session {
                time_limit_ms,
                memory_max,
            } => {
                time_limit_ms <= limit_ms(gate.time_limit)
                    && memory_cap(gate.memory_max)
                        .is_none_or(|cap| memory_max.is_some_and(|max| max <= cap))
            }
        }
    }
}

pub(crate) struct Verdict {
    pub(crate) passed: bool,
    by: RanBy,
    pub(crate) run: EarlierPass,
}

pub(crate) struct VerdictsOnFiles(Vec<Verdict>);

impl VerdictsOnFiles {
    pub(crate) fn of(
        store: &mut Store,
        check: &RunCheck,
        tree: &str,
    ) -> Result<VerdictsOnFiles, Error> {
        let mut verdicts = step_verdicts(store, check, tree)?;
        verdicts.extend(session_verdicts(store, check, tree)?);
        Ok(VerdictsOnFiles(verdicts))
    }

    pub(crate) fn last_failed_at(&self) -> Option<Timestamp> {
        self.0
            .iter()
            .filter(|verdict| !verdict.passed)
            .map(|verdict| verdict.run.at)
            .max()
    }

    pub(crate) fn latest(self) -> Option<Verdict> {
        self.0
            .into_iter()
            .max_by_key(|verdict| (verdict.run.at, !verdict.passed, verdict.run.job))
    }

    fn newest_pass(self, counts: impl Fn(&Verdict) -> bool) -> Option<EarlierPass> {
        let failed_at = self.last_failed_at();
        self.0
            .into_iter()
            .filter(|verdict| {
                verdict.passed
                    && failed_at.is_none_or(|failed_at| verdict.run.at > failed_at)
                    && counts(verdict)
            })
            .map(|verdict| verdict.run)
            .max_by_key(|run| (run.at, run.job))
    }

    pub(crate) fn session_pass_for_gate(self, unit: UnitId, gate: &RunCheck) -> Option<JobId> {
        self.newest_pass(|verdict| {
            verdict.run.unit.is_none_or(|by| by == unit)
                && verdict.by.in_a_session_no_looser_than(gate)
        })
        .and_then(|pass| pass.job)
    }
}

pub(crate) fn already_passed(
    store: &mut Store,
    check: &RunCheck,
    tree: &str,
) -> Result<Option<EarlierPass>, Error> {
    Ok(VerdictsOnFiles::of(store, check, tree)?
        .latest()
        .filter(|latest| latest.passed)
        .map(|latest| latest.run))
}

pub fn passed_before(
    store: &mut Store,
    os: &dyn Os,
    gate: &RunCheck,
    same_check: &[RunCheck],
    asked: &ToGate<'_>,
) -> Result<Option<JobId>, Error> {
    if asked.pull_requests.len() != 1 {
        return Ok(None);
    }
    let mut verdicts = Vec::new();
    for check in std::iter::once(gate).chain(same_check) {
        verdicts.extend(VerdictsOnFiles::of(store, check, asked.files)?.0);
    }
    let Some(EarlierPass {
        job: Some(job), at, ..
    }) = VerdictsOnFiles(verdicts).newest_pass(|verdict| verdict.run.unit.is_some())
    else {
        return Ok(None);
    };
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    for run in stack_gate_runs(store, os, gate)? {
        if run.verdict == CheckVerdict::Fail && run.at >= at && may_hold(&git, asked, &run.commit)?
        {
            return Ok(None);
        }
    }
    Ok(Some(job))
}

fn may_hold(git: &Git<'_>, asked: &ToGate<'_>, commit: &str) -> Result<bool, Error> {
    let files = format!("{commit}^{{tree}}");
    let known = git.ran(asked.tree, &["rev-parse", "--verify", "--quiet", &files])?;
    Ok(known.code != Some(0) || known.stdout.trim_end() == asked.files)
}

fn step_verdicts(store: &mut Store, check: &RunCheck, tree: &str) -> Result<Vec<Verdict>, Error> {
    let tracker = Tracker::new(store);
    let latest = tracker.verdict_on_tree(&check.name, &check.command, tree)?;
    let failure = tracker.failure_on_tree(&check.name, &check.command, tree)?;
    let verdict = |run: VerdictRun| Verdict {
        passed: run.verdict == CheckVerdict::Pass,
        by: RanBy::Step,
        run: EarlierPass {
            unit: Some(run.unit),
            job: run.job.map(JobId),
            at: run.at,
        },
    };
    Ok([latest, failure]
        .into_iter()
        .flatten()
        .map(verdict)
        .collect())
}

struct SessionRow {
    job: JobId,
    unit: Option<UnitId>,
    passed: bool,
    by: RanBy,
}

fn session_verdicts(store: &Store, check: &RunCheck, tree: &str) -> Result<Vec<Verdict>, Error> {
    let rows: Vec<SessionRow> = store
        .sql()?
        .prepare(
            "SELECT job, unit, passed_on IS NOT NULL, time_limit_ms, memory_max
             FROM session_check_tree
             WHERE check_name = ?1 AND command = ?2 AND started_on = ?3
             UNION ALL
             SELECT job, NULL, verdict IS 'pass' AND ended_on IS started_on, time_limit_ms, memory_max
             FROM owner_check_run
             WHERE check_name = ?1 AND command = ?2 AND started_on = ?3",
        )?
        .query_map(
            params![check.name, serde_json::to_string(&check.command)?, tree],
            |row| {
                Ok(SessionRow {
                    job: JobId(row.get(0)?),
                    unit: row.get::<_, Option<i64>>(1)?.map(UnitId),
                    passed: row.get(2)?,
                    by: RanBy::Session {
                        time_limit_ms: row.get(3)?,
                        memory_max: row.get(4)?,
                    },
                })
            },
        )?
        .collect::<Result<_, _>>()?;
    let mut verdicts = Vec::new();
    for row in rows {
        let job = load_job(store.sql()?, row.job)?;
        let Some(at) = job.ended_at else {
            continue;
        };
        let (ending, stopped_past_limit) = ended_job(&job, store)?;
        let failed = matches!(
            verdict_of(&ending, stopped_past_limit, check.time_limit),
            Judged::Fail { .. }
        );
        if row.passed || failed {
            verdicts.push(Verdict {
                passed: row.passed,
                by: row.by,
                run: EarlierPass {
                    unit: row.unit,
                    job: Some(job.id),
                    at,
                },
            });
        }
    }
    Ok(verdicts)
}
