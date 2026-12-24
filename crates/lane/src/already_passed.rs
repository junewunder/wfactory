use jiff::Timestamp;
use jobs::{JobId, load_job};
use os::Os;
use rusqlite::params;
use store::Store;
use tracker::{CheckVerdict, Tracker, UnitId};

use crate::check::{Judged, RunCheck, verdict_of};
use crate::git::Git;
use crate::since_pass::stack_gate_runs;
use crate::tools::ended_job;
use crate::{DEFAULT_GIT_LIMIT, EarlierPasses, Error, Gated, StackGate, ToGate};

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

pub struct StackChecks<'a> {
    pub full: &'a RunCheck,
    pub same_as_full: &'a [RunCheck],
    pub quick: Option<&'a RunCheck>,
}

struct Known {
    passed: bool,
    by: StackGate,
    job: Option<JobId>,
    at: Timestamp,
}

impl Known {
    fn latest(verdicts: impl IntoIterator<Item = Known>) -> Option<Known> {
        verdicts
            .into_iter()
            .max_by_key(|known| (known.at, !known.passed))
    }
}

pub fn passed_before(
    store: &mut Store,
    os: &dyn Os,
    checks: &StackChecks<'_>,
    asked: &ToGate<'_>,
) -> Result<Option<Gated>, Error> {
    let since = match asked.earlier_passes {
        EarlierPasses::NotCounted => return Ok(None),
        EarlierPasses::Counted => None,
        EarlierPasses::StartedSince(since) => Some(since),
    };
    let full = std::iter::once(checks.full).chain(checks.same_as_full);
    let full = latest_known(store, os, StackGate::Full, full, asked, since)?;
    let quick = match checks.quick.filter(|_| asked.pull_requests.is_empty()) {
        Some(quick) => latest_known(store, os, StackGate::Quick, [quick], asked, since)?,
        None => None,
    };
    let judges = match asked.check {
        StackGate::Quick => [full.filter(|known| known.passed), quick],
        StackGate::Full => [full, quick.filter(|known| !known.passed)],
    };
    let Some(Known {
        passed: true,
        by,
        job: Some(job),
        ..
    }) = Known::latest(judges.into_iter().flatten())
    else {
        return Ok(None);
    };
    if let Some(since) = since
        && load_job(store.sql()?, job)?.launched_at < since
    {
        return Ok(None);
    }
    Ok(Some(Gated::PassedBefore { job, by }))
}

fn latest_known<'c>(
    store: &mut Store,
    os: &dyn Os,
    by: StackGate,
    checks: impl IntoIterator<Item = &'c RunCheck>,
    asked: &ToGate<'_>,
    since: Option<Timestamp>,
) -> Result<Option<Known>, Error> {
    let mut of_units = Vec::new();
    let mut gate = None;
    for check in checks {
        gate.get_or_insert(check);
        of_units.extend(latest_verdict(store, check, asked.files)?);
    }
    let of_units = latest_of(of_units).map(|latest| Known {
        passed: latest.passed,
        by,
        job: latest.run.job,
        at: latest.run.at,
    });
    let branch_alone = asked.pull_requests.is_empty();
    let unit_passed = of_units.as_ref().is_some_and(|known| known.passed);
    let Some(gate) = gate.filter(|_| branch_alone || unit_passed) else {
        return Ok(of_units);
    };
    let not_before = of_units.as_ref().map(|known| known.at).max(since);
    let mut newest_first = stack_gate_runs(store, os, gate)?;
    newest_first.sort_by_key(|run| std::cmp::Reverse(run.at));
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    let mut of_stacks = None;
    for run in newest_first {
        if Some(run.at) < not_before {
            break;
        }
        let passed = run.verdict == CheckVerdict::Pass;
        if passed && !branch_alone {
            continue;
        }
        let counts = match ran_on_the_same_files(&git, asked, &run.commit)? {
            Some(same) => same,
            None => !passed,
        };
        if counts {
            of_stacks = Some(Known {
                passed,
                by,
                job: Some(run.job),
                at: run.at,
            });
            break;
        }
    }
    Ok(Known::latest([of_units, of_stacks].into_iter().flatten()))
}

fn ran_on_the_same_files(
    git: &Git<'_>,
    asked: &ToGate<'_>,
    commit: &str,
) -> Result<Option<bool>, Error> {
    let files = format!("{commit}^{{tree}}");
    let known = git.ran(asked.tree, &["rev-parse", "--verify", "--quiet", &files])?;
    Ok((known.code == Some(0)).then(|| known.stdout.trim_end() == asked.files))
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
    let runs: Vec<(i64, i64, bool)> = store
        .sql()?
        .prepare(
            "SELECT job, unit, passed_on IS NOT NULL FROM session_check_tree
             WHERE check_name = ?1 AND command = ?2 AND started_on = ?3",
        )?
        .query_map(
            params![check.name, serde_json::to_string(&check.command)?, tree],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    let mut verdicts = Vec::new();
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
            verdicts.push(LatestVerdict { passed, run });
        }
    }
    Ok(latest_of(verdicts))
}
