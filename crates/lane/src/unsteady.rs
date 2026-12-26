use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, ErrorKind};
use std::path::{Path, PathBuf};

use failures::{FoundIn, Named};
use jiff::Timestamp;
use jobs::{Job, JobId, load_job};
use rusqlite::params;
use store::Store;
use tracker::{CheckVerdict, Tracker};

use crate::Error;
use crate::check::{Judged, RunCheck};
use crate::what_failed::start_of;

pub(crate) const NOTE_BYTES: usize = 900;
const NAME_BYTES: usize = 200;
const HEADING: &str = "Known to be unsteady, from the record of earlier runs:\n";
const LEFT_OUT_BYTES: usize = 50;
const SETTLES_NOTHING: &str = "The check is still failed. Where such a test covers files this change touches, a rerun settles nothing about the change.\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HowOften {
    pub times: u32,
    pub last_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsteadyTest {
    pub name: String,
    pub binary_if_several_of_that_name_failed: Option<String>,
    pub failed_where_the_check_passed: Option<HowOften>,
    pub run_twice_by_passing_gates: Option<HowOften>,
}

struct Judgement {
    files: String,
    passed: bool,
    at: Timestamp,
    output: Option<PathBuf>,
}

pub(crate) struct NotOnRecordYet<'a> {
    pub(crate) job: &'a Job,
    pub(crate) files: &'a str,
}

pub(crate) fn unsteady_among(
    store: &mut Store,
    check: &RunCheck,
    judged: &Judged,
    output: &Path,
    this_run: Option<NotOnRecordYet<'_>>,
) -> Vec<UnsteadyTest> {
    if !matches!(judged, Judged::Fail { .. }) {
        return Vec::new();
    }
    looked_up(store, check, output, this_run)
        .inspect_err(|error| {
            tracing::warn!(
                name: "check.unsteady_tests_unread",
                check = check.name,
                why = %error,
                "check.unsteady_tests_unread"
            );
        })
        .unwrap_or_default()
}

fn looked_up(
    store: &mut Store,
    check: &RunCheck,
    output: &Path,
    this_run: Option<NotOnRecordYet<'_>>,
) -> Result<Vec<UnsteadyTest>, Error> {
    let failed = failed_tests_in(output)?;
    if failed.is_empty() {
        return Ok(Vec::new());
    }
    let run_twice: BTreeMap<String, HowOften> = Tracker::new(store)
        .flaky_tests()?
        .into_iter()
        .map(|flaky| {
            let how_often = HowOften {
                times: flaky.times,
                last_at: flaky.last_at,
            };
            (flaky.test, how_often)
        })
        .collect();
    let failures = failures_where_the_check_passed(judgements(store, check, this_run)?)?;
    Ok(each_once(&failed)
        .into_iter()
        .filter_map(|test| {
            let failed_at = failures
                .iter()
                .filter(|(_, tests)| tests.iter().any(|other| test.may_be(other)))
                .map(|(at, _)| *at);
            let unsteady = UnsteadyTest {
                name: test.name.clone(),
                binary_if_several_of_that_name_failed: binary_of(test)
                    .filter(|_| several_of_its_name(test, &failed))
                    .map(str::to_owned),
                failed_where_the_check_passed: how_often(failed_at),
                run_twice_by_passing_gates: run_twice.get(&test.name).copied(),
            };
            (unsteady.failed_where_the_check_passed.is_some()
                || unsteady.run_twice_by_passing_gates.is_some())
            .then_some(unsteady)
        })
        .collect())
}

fn each_once(failed: &[Named]) -> Vec<&Named> {
    failed
        .iter()
        .enumerate()
        .filter(|(at, test)| !failed[..*at].contains(test))
        .map(|(_, test)| test)
        .collect()
}

fn binary_of(test: &Named) -> Option<&str> {
    match &test.found_in {
        FoundIn::Test { binary } => binary.as_deref(),
        FoundIn::Build { .. } => None,
    }
}

fn several_of_its_name(test: &Named, failed: &[Named]) -> bool {
    failed
        .iter()
        .any(|other| other.name == test.name && other.found_in != test.found_in)
}

fn how_often(failed_at: impl Iterator<Item = Timestamp>) -> Option<HowOften> {
    failed_at.fold(None, |so_far: Option<HowOften>, at| {
        Some(so_far.map_or(
            HowOften {
                times: 1,
                last_at: at,
            },
            |so_far| HowOften {
                times: so_far.times + 1,
                last_at: so_far.last_at.max(at),
            },
        ))
    })
}

fn failed_tests_in(output: &Path) -> Result<Vec<Named>, Error> {
    let read = std::fs::File::open(output).and_then(|file| failures::results(BufReader::new(file)));
    match read {
        Ok(results) => Ok(results
            .unwrap_or_default()
            .failed
            .into_iter()
            .filter(Named::is_a_test)
            .collect()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(Error::Io {
            what: "read",
            path: output.to_path_buf(),
            source,
        }),
    }
}

fn failures_where_the_check_passed(
    judgements: Vec<Judgement>,
) -> Result<Vec<(Timestamp, Vec<Named>)>, Error> {
    let passed_on: BTreeSet<String> = judgements
        .iter()
        .filter(|run| run.passed)
        .map(|run| run.files.clone())
        .collect();
    judgements
        .into_iter()
        .filter(|run| !run.passed && passed_on.contains(&run.files))
        .filter_map(|run| Some((run.at, run.output?)))
        .map(|(at, output)| Ok((at, failed_tests_in(&output)?)))
        .collect()
}

fn judgements(
    store: &mut Store,
    check: &RunCheck,
    this_run: Option<NotOnRecordYet<'_>>,
) -> Result<Vec<Judgement>, Error> {
    let tracker = Tracker::new(store);
    let of_steps = tracker.runs_on_trees(&check.name, &check.command)?;
    let of_keyed_steps = tracker.runs_under_keys(&check.name, &check.command)?;
    let mut judgements = Vec::new();
    for run in of_steps {
        let Some(verdict) = run.verdict else {
            continue;
        };
        judgements.push(Judgement {
            files: run.files.unwrap_or(run.tree),
            passed: verdict == CheckVerdict::Pass,
            at: run.at,
            output: output_of(store, run.job)?,
        });
    }
    for run in of_keyed_steps {
        judgements.push(Judgement {
            files: run.key,
            passed: run.verdict == CheckVerdict::Pass,
            at: run.at,
            output: output_of(store, run.job)?,
        });
    }
    judgements.extend(judgements_of_sessions(store, check)?);
    judgements.extend(this_run.and_then(|NotOnRecordYet { job, files }| {
        Some(Judgement {
            files: files.to_owned(),
            passed: false,
            at: job.ended_at?,
            output: Some(job.spec.output.clone()),
        })
    }));
    Ok(judgements)
}

fn output_of(store: &Store, job: Option<i64>) -> Result<Option<PathBuf>, Error> {
    let Some(job) = job else {
        return Ok(None);
    };
    Ok(Some(load_job(store.sql()?, JobId(job))?.spec.output))
}

fn judgements_of_sessions(store: &Store, check: &RunCheck) -> Result<Vec<Judgement>, Error> {
    let rows: Vec<(i64, String, bool)> = store
        .sql()?
        .prepare(
            "SELECT job, started_on, passed_on IS NOT NULL FROM session_check_tree
             WHERE check_name = ?1 AND command = ?2
               AND (passed_on IS NOT NULL OR failed_on IS NOT NULL)
             UNION ALL
             SELECT job, started_on, verdict = 'pass' FROM owner_check_run
             WHERE check_name = ?1 AND command = ?2
               AND verdict IN ('pass', 'fail') AND ended_on = started_on",
        )?
        .query_map(
            params![check.name, serde_json::to_string(&check.command)?],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    let mut judgements = Vec::new();
    for (job, files, passed) in rows {
        let job = load_job(store.sql()?, JobId(job))?;
        let Some(at) = job.ended_at else {
            continue;
        };
        judgements.push(Judgement {
            files,
            passed,
            at,
            output: Some(job.spec.output),
        });
    }
    Ok(judgements)
}

fn times(count: u32) -> String {
    match count {
        1 => String::from("once"),
        2 => String::from("twice"),
        more => format!("{more} times"),
    }
}

impl UnsteadyTest {
    fn in_words(&self) -> String {
        let on_the_same_files = self.failed_where_the_check_passed.map(|seen| {
            format!(
                "failed {} on files this check also passed on, last at {}",
                times(seen.times),
                seen.last_at
            )
        });
        let alone = self.run_twice_by_passing_gates.map(|seen| {
            format!(
                "a test of this name failed and then passed alone {} in gates that passed, last at {}",
                times(seen.times),
                seen.last_at
            )
        });
        let seen: Vec<String> = [on_the_same_files, alone].into_iter().flatten().collect();
        let binary = self
            .binary_if_several_of_that_name_failed
            .as_ref()
            .map_or_else(String::new, |binary| {
                format!(" in {}", start_of(binary, NAME_BYTES))
            });
        format!(
            "- {}{binary}: {}\n",
            start_of(&self.name, NAME_BYTES),
            seen.join("; ")
        )
    }
}

pub(crate) fn note(tests: &[UnsteadyTest]) -> Option<String> {
    if tests.is_empty() {
        return None;
    }
    let mut said = String::from(HEADING);
    for (before, test) in tests.iter().enumerate() {
        let line = test.in_words();
        if before > 0
            && said.len() + line.len() + LEFT_OUT_BYTES + SETTLES_NOTHING.len() > NOTE_BYTES
        {
            said.push_str(&format!(
                "and {} more with such a record\n",
                tests.len() - before
            ));
            break;
        }
        said.push_str(&line);
    }
    said.push_str(SETTLES_NOTHING);
    Some(said)
}
