use serde::{Deserialize, Serialize};
use wf::{Factory, FailureNames, WhenRedAtBase};

pub const RED_BASE: &str = "WFACTORY_RED_BASE";

const STRICT: &str = "strict";
const COMPARE: &str = "compare";
const TO_RUN_AGAIN: &str = r"^(?:failed test|refused): (\S+: (?:starts too many services|\S+$))";
const FAILED_TESTS_AND_REFUSED_FILES: &str = r"^(?:failed test|refused): (.+)$";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Strict,
    Compare,
}

impl Mode {
    pub fn from_env() -> Result<Mode, String> {
        let value = std::env::var_os(RED_BASE).map(|value| value.to_string_lossy().into_owned());
        Mode::read(value.as_deref())
    }

    fn read(value: Option<&str>) -> Result<Mode, String> {
        match value {
            None | Some(STRICT) => Ok(Mode::Strict),
            Some(COMPARE) => Ok(Mode::Compare),
            Some(other) => Err(format!(
                "{RED_BASE} is {other:?}: set it to {STRICT} for the gate to fail whenever cargo xtask check does, or {COMPARE} for it to pass a change whose failing tests all fail at its merge base too"
            )),
        }
    }

    pub fn register(self, factory: Factory) -> Factory {
        factory.env(
            RED_BASE,
            match self {
                Mode::Strict => STRICT,
                Mode::Compare => COMPARE,
            },
        )
    }

    fn red_base(self) -> Result<RedBase, String> {
        match self {
            Mode::Strict => Ok(RedBase::Strict),
            Mode::Compare => names(FAILED_TESTS_AND_REFUSED_FILES).map(RedBase::Compare),
        }
    }
}

pub fn to_run_again() -> Result<FailureNames, String> {
    names(TO_RUN_AGAIN)
}

fn names(pattern: &str) -> Result<FailureNames, String> {
    FailureNames::new(pattern).map_err(|error| error.to_string())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedBase {
    #[default]
    Strict,
    Compare(FailureNames),
}

impl RedBase {
    pub fn from_env() -> Result<RedBase, String> {
        Mode::from_env()?.red_base()
    }

    #[cfg(test)]
    pub fn read(value: Option<&str>) -> Result<RedBase, String> {
        Mode::read(value)?.red_base()
    }

    pub fn is_strict(&self) -> bool {
        *self == RedBase::Strict
    }

    pub fn when_red(&self) -> Option<WhenRedAtBase> {
        match self {
            RedBase::Strict => None,
            RedBase::Compare(names) => Some(WhenRedAtBase::NoNewFailures(names.clone())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_FAILED: &str = include_str!("../../../xtask/src/test_run/two_failed.txt");
    const FIRST: &str = "first/tests/first.rs: tests::first_made_up";
    const SECOND: &str = "second/tests/second.rs: second_made_up";

    fn named(output: &str) -> wf::anyhow::Result<Vec<String>> {
        let RedBase::Compare(names) =
            RedBase::read(Some(COMPARE)).map_err(wf::anyhow::Error::msg)?
        else {
            wf::anyhow::bail!("compare must hold a pattern");
        };
        Ok(names.named_in(output.as_bytes())?)
    }

    #[test]
    fn each_failed_test_is_named_once_with_its_file_and_a_flaky_one_that_passed_is_not()
    -> wf::anyhow::Result<()> {
        assert!(
            TWO_FAILED.contains("\nflaky test: passes_alone\n")
                && TWO_FAILED.contains("\ntest result: FAILED. ")
        );
        assert_eq!(named(TWO_FAILED)?, [FIRST, SECOND]);
        Ok(())
    }

    #[test]
    fn only_the_failure_the_unit_adds_is_new() -> wf::anyhow::Result<()> {
        let base: String = TWO_FAILED
            .split_inclusive('\n')
            .filter(|line| !line.contains("second"))
            .collect();
        let base = named(&base)?;
        assert_eq!(base, [FIRST]);
        let mut added = named(TWO_FAILED)?;
        added.retain(|name| !base.contains(name));
        assert_eq!(added, [SECOND]);
        Ok(())
    }

    #[test]
    fn a_file_refused_beside_a_test_that_fails_at_the_base_is_new() -> wf::anyhow::Result<()> {
        let refused = "a/tests/a.rs: starts too many services: 13, and 12 when run again alone, and its number is 4";
        let output = TWO_FAILED.replace("2 failed:", "3 failed:") + "refused: " + refused + "\n";
        let mut added = named(&output)?;
        added.retain(|name| ![FIRST, SECOND].contains(&name.as_str()));
        assert_eq!(added, [refused]);
        Ok(())
    }

    #[test]
    fn what_named_tests_can_judge_is_named_by_its_file_and_not_by_a_count_that_varies()
    -> wf::anyhow::Result<()> {
        assert!(
            include_str!("../../../xtask/src/test_run/services.rs")
                .contains("pub const TOO_MANY: &str = \"starts too many services\";"),
            "TO_RUN_AGAIN must name a file refused for its services in the words cargo xtask named-tests knows it by"
        );
        let output = format!(
            "{TWO_FAILED}refused: a/tests/a.rs: starts too many services: 13, and 12 when run again alone, and its number is 4\nrefused: b/tests/b.rs: took 40.0s of processor time\n    refused: q/tests/q.rs: starts too many services: quoted\n"
        );
        let again = to_run_again().map_err(wf::anyhow::Error::msg)?;
        assert_eq!(
            again.named_in(output.as_bytes())?,
            ["a/tests/a.rs: starts too many services", FIRST, SECOND]
        );
        Ok(())
    }

    #[test]
    fn xtask_reads_the_change_a_base_is_run_for_where_the_lane_names_it() {
        let read = format!(
            "SET_AT_THE_BASE_OF_A_CHANGE: &str = \"{}\";",
            lane::WF_BASE_OF
        );
        assert!(
            include_str!("../../../xtask/src/test_run/at_base.rs").contains(&read),
            "write in at_base.rs {read}, or a test file a change adds fails at its base and calls the branch broken"
        );
    }

    #[test]
    fn a_failure_that_is_no_named_test_leaves_nothing_named_so_it_stays_strict()
    -> wf::anyhow::Result<()> {
        for output in [
            "xtask check: cargo clippy\nerror[E0425]: cannot find value `made_up` in this scope\n --> src/lib.rs:5:9\nerror: could not compile `made` (lib test) due to 1 previous error\nError: cargo clippy: cargo clippy found warnings\n",
            "xtask check: tests\nerror: could not compile `made` (test \"up\") due to 1 previous error\nError: tests: the tests do not build\n",
            "Diff in /w/src/lib.rs:1:\n-fn  a() {}\n+fn a() {}\nError: cargo fmt: cargo fmt found unformatted code: run cargo fmt --all\n",
            "xtask check: comment lint\nsrc/lib.rs:1\nError: comment lint: say it in code\n",
            "test a ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\n    failed test: one/tests/one.rs: quoted\nError: tests: 2 failed:\none/tests/one.rs: a\nkilled/tests/killed.rs: signal: 9 (SIGKILL)\n",
        ] {
            assert_eq!(named(output)?, Vec::<String>::new(), "{output}");
        }
        Ok(())
    }

    #[test]
    fn only_strict_and_compare_are_read_and_strict_is_the_default() {
        for strict in [None, Some(STRICT)] {
            assert_eq!(RedBase::read(strict), Ok(RedBase::Strict));
        }
        for other in ["", "Compare", "on"] {
            let why = RedBase::read(Some(other)).err().unwrap_or_default();
            assert!(why.contains(STRICT) && why.contains(COMPARE), "{why}");
        }
    }
}
