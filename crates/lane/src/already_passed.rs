use jiff::Timestamp;
use jobs::{JobId, load_job};
use rusqlite::params;
use store::Store;
use tracker::{CheckVerdict, Tracker, UnitId};

use crate::Error;
use crate::check::{Judged, RunCheck, verdict_of};
use crate::tools::ended_job;

pub(crate) struct EarlierPass {
    pub(crate) unit: UnitId,
    pub(crate) job: Option<JobId>,
    pub(crate) at: Timestamp,
}

pub(crate) fn already_passed(
    store: &mut Store,
    check: &RunCheck,
    tree: &str,
) -> Result<Option<EarlierPass>, Error> {
    let by_step = Tracker::new(store)
        .verdict_on_tree(&check.name, &check.command, tree)?
        .map(|run| {
            (
                run.verdict == CheckVerdict::Pass,
                EarlierPass {
                    unit: run.unit,
                    job: run.job.map(JobId),
                    at: run.at,
                },
            )
        });
    let by_session = latest_session_verdict(store, check, tree)?;
    Ok([by_step, by_session]
        .into_iter()
        .flatten()
        .max_by_key(|(_, run)| run.at)
        .and_then(|(passed, run)| passed.then_some(run)))
}

fn latest_session_verdict(
    store: &Store,
    check: &RunCheck,
    tree: &str,
) -> Result<Option<(bool, EarlierPass)>, Error> {
    let runs: Vec<(i64, i64, bool)> = store
        .sql()?
        .prepare(
            "SELECT job, unit, passed_on IS NOT NULL FROM session_check_tree
             WHERE check_name = ?1 AND command = ?2 AND started_on = ?3 ORDER BY job DESC",
        )?
        .query_map(
            params![check.name, serde_json::to_string(&check.command)?, tree],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    for (job, unit, passed) in runs {
        let job = load_job(store.sql()?, JobId(job))?;
        let Some(at) = job.ended_at else {
            continue;
        };
        let (ending, stopped_past_limit) = ended_job(&job, store)?;
        let failed = matches!(
            verdict_of(&ending, stopped_past_limit, check.time_limit),
            Judged::Fail { .. }
        );
        if passed || failed {
            let run = EarlierPass {
                unit: UnitId(unit),
                job: Some(job.id),
                at,
            };
            return Ok(Some((passed, run)));
        }
    }
    Ok(None)
}
