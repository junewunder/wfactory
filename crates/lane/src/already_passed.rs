use jiff::Timestamp;
use jobs::{Job, JobId, load_job};
use os::Os;
use rusqlite::params;
use store::Store;
use tracker::{CheckVerdict, Tracker, UnitId};

use crate::check::{Judged, RunCheck, verdict_of};
use crate::git::Git;
use crate::since_pass::stack_gate_runs;
use crate::tools::ended_job;
use crate::{DEFAULT_GIT_LIMIT, Error, ToGate};

pub(crate) struct EarlierPass {
    pub(crate) unit: UnitId,
    pub(crate) job: Option<JobId>,
    pub(crate) at: Timestamp,
}

pub(crate) struct LatestVerdict {
    pub(crate) passed: bool,
    pub(crate) run: EarlierPass,
}

fn latest_of(verdicts: impl IntoIterator<Item = LatestVerdict>) -> Option<LatestVerdict> {
    verdicts
        .into_iter()
        .max_by_key(|latest| (latest.run.at, !latest.passed))
}

pub(crate) fn already_passed(
    store: &mut Store,
    check: &RunCheck,
    tree: &str,
) -> Result<Option<EarlierPass>, Error> {
    Ok(latest_verdict(store, check, tree)?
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
        verdicts.extend(latest_verdict(store, check, asked.files)?);
    }
    let Some(LatestVerdict {
        passed: true,
        run: EarlierPass {
            job: Some(job), at, ..
        },
    }) = latest_of(verdicts)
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

pub(crate) fn latest_verdict(
    store: &mut Store,
    check: &RunCheck,
    tree: &str,
) -> Result<Option<LatestVerdict>, Error> {
    let by_step = Tracker::new(store)
        .verdict_on_tree(&check.name, &check.command, tree)?
        .map(|run| LatestVerdict {
            passed: run.verdict == CheckVerdict::Pass,
            run: EarlierPass {
                unit: run.unit,
                job: run.job.map(JobId),
                at: run.at,
            },
        });
    let by_session = latest_session_verdict(store, check, tree)?;
    Ok(latest_of([by_step, by_session].into_iter().flatten()))
}

fn latest_session_verdict(
    store: &Store,
    check: &RunCheck,
    tree: &str,
) -> Result<Option<LatestVerdict>, Error> {
    let runs = session_runs(store, check, |started_on| started_on == tree)?;
    Ok(latest_of(runs.into_iter().filter_map(|run| {
        let (at, judged) = run.ended?;
        let failed = matches!(judged, Judged::Fail { .. });
        (run.passed_on_its_files || failed).then_some(LatestVerdict {
            passed: run.passed_on_its_files,
            run: EarlierPass {
                unit: run.unit,
                job: Some(run.job.id),
                at,
            },
        })
    })))
}

pub(crate) struct SessionRun {
    pub(crate) unit: UnitId,
    pub(crate) job: Job,
    pub(crate) started_on: String,
    pub(crate) passed_on_its_files: bool,
    pub(crate) ended: Option<(Timestamp, Judged)>,
}

pub(crate) fn session_runs(
    store: &Store,
    check: &RunCheck,
    wanted: impl Fn(&str) -> bool,
) -> Result<Vec<SessionRun>, Error> {
    let rows: Vec<(i64, i64, String, bool)> = store
        .sql()?
        .prepare(
            "SELECT job, unit, started_on, passed_on IS NOT NULL FROM session_check_tree
             WHERE check_name = ?1 AND command = ?2",
        )?
        .query_map(
            params![check.name, serde_json::to_string(&check.command)?],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?
        .collect::<Result<_, _>>()?;
    let mut runs = Vec::new();
    for (job, unit, started_on, passed_on_its_files) in rows {
        if !wanted(&started_on) {
            continue;
        }
        let job = load_job(store.sql()?, JobId(job))?;
        let ended = match job.ended_at {
            None => None,
            Some(at) => {
                let (ending, stopped_past_limit) = ended_job(&job, store)?;
                Some((
                    at,
                    verdict_of(&ending, stopped_past_limit, check.time_limit),
                ))
            }
        };
        runs.push(SessionRun {
            unit: UnitId(unit),
            job,
            started_on,
            passed_on_its_files,
            ended,
        });
    }
    Ok(runs)
}
