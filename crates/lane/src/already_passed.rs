use std::collections::BTreeSet;

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, load_job};
use os::Os;
use rusqlite::params;
use store::Store;
use tracker::{CheckVerdict, OnTree, Tracker, UnitId, VerdictRun};

use crate::check::{Judged, RunCheck, limit_ms, memory_cap, verdict_of};
use crate::each_package::PackageFiles;
use crate::files_here::{
    a_commit_can_hold, git_tree_of, hold_submodules, start_of_any_checkout_of,
};
use crate::git::Git;
use crate::since_pass::stack_gate_runs;
use crate::tests_ran::{OUTPUT_GONE_AND_NO_PASS_KEPT, TestsRan, pass_of_job_counts};
use crate::tools::ended_job;
use crate::{DEFAULT_GIT_LIMIT, EarlierPasses, Error, Gated, StackGate, ToGate};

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

#[derive(Clone, Copy)]
pub(crate) enum OnFiles<'a> {
    Commit(&'a str),
    Here(&'a str),
}

impl<'a> OnFiles<'a> {
    pub(crate) fn as_kept(self) -> &'a str {
        match self {
            OnFiles::Commit(files) | OnFiles::Here(files) => files,
        }
    }

    pub(crate) fn may_be_those_of_a_run_on(self, ran_on: &str) -> bool {
        match self {
            OnFiles::Commit(tree) => git_tree_of(ran_on) == tree,
            OnFiles::Here(files) => {
                ran_on == files || (!hold_submodules(ran_on) && ran_on == git_tree_of(files))
            }
        }
    }

    fn start_of_any_checkout(self) -> Option<String> {
        match self {
            OnFiles::Commit(tree) => Some(start_of_any_checkout_of(tree)),
            OnFiles::Here(_) => None,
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
        files: OnFiles<'_>,
    ) -> Result<VerdictsOnFiles, Error> {
        let mut verdicts = step_verdicts(store, check, files)?;
        verdicts.extend(session_verdicts(store, check, files)?);
        Ok(VerdictsOnFiles(verdicts))
    }

    pub(crate) fn of_package_files_and_for_no_gate(
        store: &Store,
        check: &RunCheck,
        package_files: OnFiles<'_>,
    ) -> Result<VerdictsOnFiles, Error> {
        let rows = session_rows(store, check, package_files, ON_PACKAGE_FILES)?;
        Ok(VerdictsOnFiles(ended_verdicts(store, check, rows)?))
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

    fn known_to_the_stack_lander(self, by: StackGate) -> Option<Known> {
        let failure = self.last_failed_at().map(|at| Known {
            passed: false,
            by,
            job: None,
            at,
        });
        let units_pass = self
            .newest_pass(|verdict| verdict.run.unit.is_some())
            .map(|run| Known {
                passed: true,
                by,
                job: run.job,
                at: run.at,
            });
        units_pass.or(failure)
    }
}

pub(crate) fn already_passed(
    store: &mut Store,
    check: &RunCheck,
    files: OnFiles<'_>,
) -> Result<Option<EarlierPass>, Error> {
    Ok(VerdictsOnFiles::of(store, check, files)?
        .latest()
        .filter(|latest| latest.passed)
        .map(|latest| latest.run))
}

pub(crate) fn failed_elsewhere_on_package_files(
    store: &mut Store,
    check: &RunCheck,
    package: PackageFiles<'_>,
    since: Timestamp,
) -> Result<bool, Error> {
    let mut ran_on = BTreeSet::new();
    let sessions: Vec<(i64, String)> = store
        .sql()?
        .prepare(
            "SELECT run.job, run.started_on FROM (
               SELECT job, started_on, check_name, command FROM session_check_tree
               WHERE passed_on IS NULL
               UNION ALL
               SELECT job, started_on, check_name, command FROM owner_check_run
               WHERE package_files IS NULL AND started_on IS NOT NULL
             ) AS run JOIN job ON job.id = run.job
             WHERE run.check_name = ?1 AND run.command = ?2 AND job.ended_at >= ?3",
        )?
        .query_map(
            params![
                check.name,
                serde_json::to_string(&check.command)?,
                since.as_millisecond()
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?
        .collect::<Result<_, _>>()?;
    for (job, files) in sessions {
        let job = load_job(store.sql()?, JobId(job))?;
        if let Some((_, Judged::Fail { .. }, _)) = check_ended_as(store, check, &job)? {
            ran_on.insert(files);
        }
    }
    let of_units = Tracker::new(store).runs_on_trees(&check.name, &check.command)?;
    ran_on.extend(
        of_units
            .into_iter()
            .filter(|run| run.verdict == Some(CheckVerdict::Fail) && run.at >= since)
            .map(|run| run.files.unwrap_or(run.tree)),
    );
    for files in ran_on {
        if package.may_be_those_in(check, &files)? {
            return Ok(true);
        }
    }
    Ok(false)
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
        StackGate::NamedTests => return Ok(None),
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
        of_units.extend(VerdictsOnFiles::of(store, check, OnFiles::Commit(asked.files))?.0);
    }
    let of_units = VerdictsOnFiles(of_units).known_to_the_stack_lander(by);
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

fn step_verdicts(
    store: &mut Store,
    check: &RunCheck,
    files: OnFiles<'_>,
) -> Result<Vec<Verdict>, Error> {
    let on = match files {
        OnFiles::Commit(tree) => OnTree::in_any_checkout(tree),
        OnFiles::Here(files) => OnTree {
            tree: git_tree_of(files),
            files: hold_submodules(files).then_some(files),
        },
    };
    let tracker = Tracker::new(store);
    let latest = tracker.verdict_on_tree(&check.name, &check.command, on)?;
    let failure = tracker.failure_on_tree(&check.name, &check.command, on)?;
    let verdict = |run: VerdictRun| Verdict {
        passed: run.verdict == CheckVerdict::Pass,
        by: RanBy::Step,
        run: EarlierPass {
            unit: Some(run.unit),
            job: run.job.map(JobId),
            at: run.at,
        },
    };
    let mut verdicts = Vec::new();
    for run in [latest, failure].into_iter().flatten() {
        if run.verdict == CheckVerdict::Pass
            && let Some(job) = run.job
            && !pass_of_job_counts(store, check, JobId(job))?
        {
            continue;
        }
        verdicts.push(verdict(run));
    }
    Ok(verdicts)
}

const ON_FILES: &str = "SELECT job, unit, passed_on IS NOT NULL, time_limit_ms, memory_max
     FROM session_check_tree
     WHERE check_name = ?1 AND command = ?2 AND (started_on = ?3 OR started_on > ?4 AND started_on < ?4 || char(0x10FFFF))
     UNION ALL
     SELECT job, NULL, verdict IS 'pass' AND ended_on IS started_on, time_limit_ms, memory_max
     FROM owner_check_run
     WHERE check_name = ?1 AND command = ?2 AND (started_on = ?3 OR started_on > ?4 AND started_on < ?4 || char(0x10FFFF))";

const ON_PACKAGE_FILES: &str = "SELECT job, NULL, verdict IS 'pass' AND ended_on IS started_on, time_limit_ms, memory_max
     FROM owner_check_run
     WHERE check_name = ?1 AND command = ?2 AND (package_files = ?3 OR package_files > ?4 AND package_files < ?4 || char(0x10FFFF))";

struct SessionRow {
    job: JobId,
    unit: Option<UnitId>,
    passed: bool,
    by: RanBy,
}

fn session_verdicts(
    store: &Store,
    check: &RunCheck,
    files: OnFiles<'_>,
) -> Result<Vec<Verdict>, Error> {
    let rows = session_rows(store, check, files, ON_FILES)?;
    ended_verdicts(store, check, rows)
}

fn session_rows(
    store: &Store,
    check: &RunCheck,
    files: OnFiles<'_>,
    asked: &str,
) -> Result<Vec<SessionRow>, Error> {
    Ok(store
        .sql()?
        .prepare(asked)?
        .query_map(
            params![
                check.name,
                serde_json::to_string(&check.command)?,
                files.as_kept(),
                files.start_of_any_checkout()
            ],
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
        .collect::<Result<_, _>>()?)
}

fn ended_verdicts(
    store: &Store,
    check: &RunCheck,
    rows: Vec<SessionRow>,
) -> Result<Vec<Verdict>, Error> {
    let mut verdicts = Vec::new();
    for row in rows {
        let job = load_job(store.sql()?, row.job)?;
        let Some((at, judged, _)) = check_ended_as(store, check, &job)? else {
            continue;
        };
        let passed = row.passed && judged == Judged::Pass;
        let failed = matches!(judged, Judged::Fail { .. });
        if passed || failed {
            verdicts.push(Verdict {
                passed,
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

fn ended_as(
    store: &Store,
    time_limit: SignedDuration,
    job: &Job,
) -> Result<Option<(Timestamp, Judged)>, Error> {
    let Some(at) = job.ended_at else {
        return Ok(None);
    };
    let (ending, stopped_past_limit) = ended_job(job, store)?;
    Ok(Some((
        at,
        verdict_of(&ending, stopped_past_limit, time_limit),
    )))
}

fn check_ended_as(
    store: &Store,
    check: &RunCheck,
    job: &Job,
) -> Result<Option<(Timestamp, Judged, TestsRan)>, Error> {
    let Some((at, judged)) = ended_as(store, check.time_limit, job)? else {
        return Ok(None);
    };
    let (judged, tests_ran) = check.judged_by_tests_ran(judged, &job.spec.output)?;
    Ok(Some((at, judged, tests_ran)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgedOwnerCheck {
    pub check: String,
    pub command: Vec<String>,
    pub verdict: CheckVerdict,
    pub tree: String,
    pub job: JobId,
    pub at: Timestamp,
}

pub fn judged_owner_checks(store: &Store) -> Result<Vec<JudgedOwnerCheck>, Error> {
    let rows: Vec<(i64, String, String, i64, String, bool)> = store
        .sql()?
        .prepare(
            "SELECT job, check_name, command, time_limit_ms, started_on,
               verdict IS 'pass' AND ended_on IS started_on
             FROM owner_check_run WHERE started_on IS NOT NULL ORDER BY job",
        )?
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut judged = Vec::new();
    for (job, check, command, time_limit_ms, files, passed_on_its_files) in rows {
        if !a_commit_can_hold(&files) {
            continue;
        }
        let job = load_job(store.sql()?, JobId(job))?;
        let time_limit = SignedDuration::from_millis(time_limit_ms);
        let Some((at, ended)) = ended_as(store, time_limit, &job)? else {
            continue;
        };
        let verdict = match ended {
            Judged::Fail { .. } => CheckVerdict::Fail,
            Judged::Pass if passed_on_its_files => CheckVerdict::Pass,
            Judged::Pass | Judged::NoVerdict { .. } => continue,
        };
        judged.push(JudgedOwnerCheck {
            check,
            command: serde_json::from_str(&command)?,
            verdict,
            tree: git_tree_of(&files).to_owned(),
            job: job.id,
            at,
        });
    }
    Ok(judged)
}

pub(crate) struct SessionRun {
    pub(crate) job: Job,
    pub(crate) started_on: String,
    pub(crate) passed_on_its_files: bool,
    pub(crate) ended: Option<(Timestamp, Judged)>,
}

pub(crate) fn unit_session_runs(store: &Store, check: &RunCheck) -> Result<Vec<SessionRun>, Error> {
    let rows: Vec<(i64, String, bool)> = store
        .sql()?
        .prepare(
            "SELECT job, started_on, passed_on IS NOT NULL FROM session_check_tree
             WHERE check_name = ?1 AND command = ?2",
        )?
        .query_map(
            params![check.name, serde_json::to_string(&check.command)?],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    let mut runs = Vec::new();
    for (job, started_on, passed_on_its_files) in rows {
        let job = load_job(store.sql()?, JobId(job))?;
        let ended = check_ended_as(store, check, &job)?.map(|(at, judged, tests_ran)| {
            let judged = match tests_ran {
                TestsRan::NoLongerKnown if !passed_on_its_files => Judged::NoVerdict {
                    why: String::from(OUTPUT_GONE_AND_NO_PASS_KEPT),
                },
                _ => judged,
            };
            (at, judged)
        });
        runs.push(SessionRun {
            job,
            started_on,
            passed_on_its_files,
            ended,
        });
    }
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use rusqlite::params;
    use store::Store;
    use uuid::Uuid;

    use super::{ON_FILES, ON_PACKAGE_FILES, OnFiles};

    #[test]
    fn earlier_runs_on_the_same_files_are_found_by_an_index() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let files = OnFiles::Commit("tree");
        for (asked, index) in [
            (ON_FILES, "owner_check_run_on_files"),
            (ON_PACKAGE_FILES, "owner_check_run_on_package_files"),
        ] {
            let plan: Vec<String> = store
                .sql()
                .unwrap()
                .prepare(&format!("EXPLAIN QUERY PLAN {asked}"))
                .unwrap()
                .query_map(
                    params![
                        "check",
                        "[]",
                        files.as_kept(),
                        files.start_of_any_checkout()
                    ],
                    |row| row.get(3),
                )
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(
                plan.iter().any(|step| step.contains(index))
                    && !plan.iter().any(|step| step == "SCAN owner_check_run"),
                "every gate asks this, and the table keeps a row for each run of a check: {plan:#?}"
            );
        }
    }
}
