use std::io::{BufRead, BufReader, ErrorKind};
use std::path::Path;

use jobs::{JobId, load_job};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::Store;

use crate::check::{Judged, RunCheck};
use crate::finished_check::FinishedCheck;
use crate::{Cx, Error};

pub const NO_TEST_RAN: &str = "exit 0, but no test matched, or each one that did was ignored: the test results in its output count 0 run";
pub(crate) const OUTPUT_GONE_AND_NO_PASS_KEPT: &str = "exit 0, but no pass was kept of it, and its output was cut or deleted since, so whether a test ran can no longer be told";
pub const TESTS_NOT_COUNTED: &str = "How many tests it ran is unknown: no count could be read from its output, so exit 0 is all this pass rests on.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MustRunTests {
    #[default]
    OnATarget,
    Always,
    Never,
}

impl MustRunTests {
    pub(crate) fn is_on_a_target(&self) -> bool {
        *self == MustRunTests::OnATarget
    }

    pub(crate) fn run_on_a_target(self) -> MustRunTests {
        match self {
            MustRunTests::OnATarget | MustRunTests::Always => MustRunTests::Always,
            MustRunTests::Never => MustRunTests::Never,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestsRan {
    NotAsked,
    AtLeastOne,
    NotOne,
    Unknown,
    NoLongerKnown,
}

pub(crate) fn note(finished: &FinishedCheck) -> Option<String> {
    matches!(
        finished.tests_ran,
        TestsRan::Unknown | TestsRan::NoLongerKnown
    )
    .then(|| String::from(TESTS_NOT_COUNTED))
}

impl RunCheck {
    pub fn judged_by_tests_ran(
        &self,
        judged: Judged,
        output: &Path,
    ) -> Result<(Judged, TestsRan), Error> {
        if judged != Judged::Pass || self.must_run_tests != MustRunTests::Always {
            return Ok((judged, TestsRan::NotAsked));
        }
        let tests_ran = tests_ran_in(output)?;
        let judged = match tests_ran {
            TestsRan::NotOne => Judged::NoVerdict {
                why: String::from(NO_TEST_RAN),
            },
            _ => judged,
        };
        Ok((judged, tests_ran))
    }
}

fn tests_ran_in(output: &Path) -> Result<TestsRan, Error> {
    let io = |source| Error::Io {
        what: "read",
        path: output.to_path_buf(),
        source,
    };
    let mut file = match std::fs::File::open(output) {
        Ok(file) => BufReader::new(file),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(TestsRan::NoLongerKnown);
        }
        Err(error) => return Err(io(error)),
    };
    let beginning = String::from_utf8_lossy(file.fill_buf().map_err(io)?).into_owned();
    let was_cut = beginning.lines().next().is_some_and(jobs::is_cut_note);
    Ok(match failures::tests_ran(file).map_err(io)? {
        Some(ran) if ran > 0 => TestsRan::AtLeastOne,
        _ if was_cut => TestsRan::NoLongerKnown,
        Some(_) => TestsRan::NotOne,
        None => TestsRan::Unknown,
    })
}

pub(crate) fn pass_of_job_counts(
    store: &Store,
    check: &RunCheck,
    job: JobId,
) -> Result<bool, Error> {
    if check.must_run_tests != MustRunTests::Always {
        return Ok(true);
    }
    let output = load_job(store.sql()?, job)?.spec.output;
    let (judged, _) = check.judged_by_tests_ran(Judged::Pass, &output)?;
    Ok(judged == Judged::Pass)
}

impl Cx<'_> {
    pub(crate) fn pass_counts_for(&self, check: &RunCheck, effect: i64) -> Result<bool, Error> {
        if check.must_run_tests != MustRunTests::Always {
            return Ok(true);
        }
        let job: Option<i64> = self
            .store
            .sql()?
            .query_row(
                "SELECT json_extract(result, '$.job') FROM effect WHERE id = ?1",
                params![effect],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        match job {
            Some(job) => pass_of_job_counts(self.store, check, JobId(job)),
            None => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::{MustRunTests, NO_TEST_RAN, TestsRan};
    use crate::check::{Judged, RunCheck};

    const NONE: &str = "\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 0.00s\n";
    const THREE: &str = "\nrunning 3 tests\ntest a ... ok\ntest b ... ok\ntest c ... ok\n\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
    const IGNORED: &str = "\nrunning 2 tests\ntest a ... ignored\ntest b ... ignored\n\ntest result: ok. 0 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";

    fn suite(must_run_tests: MustRunTests) -> RunCheck {
        RunCheck {
            name: String::from("suite"),
            command: vec![String::from("suite")],
            time_limit: SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests,
        }
    }

    fn judged(check: &RunCheck, output: &str) -> (Judged, TestsRan) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output");
        std::fs::write(&path, output).unwrap();
        check.judged_by_tests_ran(Judged::Pass, &path).unwrap()
    }

    #[test]
    fn a_check_that_must_run_tests_passes_unless_its_whole_output_counts_none() {
        let must = suite(MustRunTests::Always);
        let empty = (
            Judged::NoVerdict {
                why: String::from(NO_TEST_RAN),
            },
            TestsRan::NotOne,
        );
        let ran = (Judged::Pass, TestsRan::AtLeastOne);
        let unknown = (Judged::Pass, TestsRan::Unknown);
        let no_longer = (Judged::Pass, TestsRan::NoLongerKnown);
        let cut = |end: &str| {
            format!(
                "wf took 900 bytes out of the start of this output at 2026-01-01T00:00:00Z, and its last 4000 bytes follow\n{end}"
            )
        };
        for (output, expected) in [
            (NONE.to_owned(), &empty),
            (format!("{NONE}{NONE}"), &empty),
            (IGNORED.to_owned(), &empty),
            (format!("{NONE}{THREE}"), &ran),
            (format!("{THREE}{NONE}"), &ran),
            (String::new(), &unknown),
            (String::from("all 12 specs passed\n"), &unknown),
            (cut(NONE), &no_longer),
            (cut("all 12 specs passed\n"), &no_longer),
            (cut(&format!("{THREE}{NONE}")), &ran),
        ] {
            assert_eq!(&judged(&must, &output), expected, "{output}");
        }
        let gone = must
            .judged_by_tests_ran(Judged::Pass, std::path::Path::new("/none/such"))
            .unwrap();
        assert_eq!(gone, no_longer);
    }

    #[test]
    fn only_a_pass_of_a_check_that_must_run_tests_is_counted() {
        for unmarked in [MustRunTests::OnATarget, MustRunTests::Never] {
            assert_eq!(
                judged(&suite(unmarked), NONE),
                (Judged::Pass, TestsRan::NotAsked)
            );
        }
        let failed = Judged::Fail {
            exit: Some(1),
            why: String::from("exit 1"),
        };
        let read = suite(MustRunTests::Always)
            .judged_by_tests_ran(failed.clone(), std::path::Path::new("/none/such"))
            .unwrap();
        assert_eq!(read, (failed, TestsRan::NotAsked));
    }

    #[test]
    fn a_check_that_says_nothing_of_tests_is_written_as_before_and_must_run_them_on_a_target() {
        let unmarked = suite(MustRunTests::default());
        let written = serde_json::to_string(&unmarked).unwrap();
        assert!(!written.contains("must_run_tests"), "{written}");
        assert_eq!(
            serde_json::from_str::<RunCheck>(&written).unwrap(),
            unmarked
        );
        for (whole, on_a_target) in [
            (MustRunTests::OnATarget, MustRunTests::Always),
            (MustRunTests::Always, MustRunTests::Always),
            (MustRunTests::Never, MustRunTests::Never),
        ] {
            assert_eq!(whole.run_on_a_target(), on_a_target);
        }
    }
}
