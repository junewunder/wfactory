use wf::{Factory, FailureNames, WhenRedAtBase};

pub const RED_BASE: &str = "WFACTORY_RED_BASE";

const STRICT: &str = "strict";
const COMPARE: &str = "compare";
const FAILED_TESTS: &str = r"^(?:test|----) (.+?)(?: - should panic)? (?:\.\.\. FAILED|stdout ----)$|^\s*process didn't exit successfully: `[^` ]+-[0-9a-f]{16}` \(.*$";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedBase {
    Strict,
    Compare(FailureNames),
}

impl RedBase {
    pub fn from_env() -> Result<RedBase, String> {
        let value = std::env::var_os(RED_BASE).map(|value| value.to_string_lossy().into_owned());
        RedBase::read(value.as_deref())
    }

    pub fn read(value: Option<&str>) -> Result<RedBase, String> {
        match value {
            None | Some(STRICT) => Ok(RedBase::Strict),
            Some(COMPARE) => FailureNames::new(FAILED_TESTS)
                .map(RedBase::Compare)
                .map_err(|error| error.to_string()),
            Some(other) => Err(format!(
                "{RED_BASE} is {other:?}: set it to {STRICT} for the gate to fail whenever cargo xtask check does, or {COMPARE} for it to pass a change whose failing tests all fail at its merge base too"
            )),
        }
    }

    pub fn register(&self, factory: Factory) -> Factory {
        factory.env(
            RED_BASE,
            match self {
                RedBase::Strict => STRICT,
                RedBase::Compare(_) => COMPARE,
            },
        )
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

    const BUILD_ERROR: &str = "\
xtask check: cargo clippy --workspace --all-targets -- -D warnings
error[E0425]: cannot find value `made_up` in this scope
error: could not compile `made` (lib test) due to 1 previous error
  process didn't exit successfully: `/bin/rustc --crate-name made -L /w/target/debug/deps` (signal: 9, SIGKILL: kill)
  process didn't exit successfully: `/w/target/debug/build/made/0123456789abcdef/out/build_script_build` (exit status: 101)
Error: cargo clippy found warnings
";

    fn gate_output(failing: &[&str]) -> String {
        let results: String = failing
            .iter()
            .map(|name| format!("test {name} ... FAILED\n"))
            .collect();
        let captured: String = failing
            .iter()
            .map(|name| {
                format!(
                    "---- {name} stdout ----\n\nthread '{name}' panicked at src/lib.rs:5:9:\nmade up\n\n"
                )
            })
            .collect();
        let listed: String = failing.iter().map(|name| format!("    {name}\n")).collect();
        format!(
            "xtask check: cargo test --workspace --no-fail-fast
     Running unittests src/lib.rs (target/debug/deps/made-0a1b)

running 9 tests
test tests::fine ... ok
test tests::slow ... ignored
{results}
failures:

{captured}
failures:
{listed}
test result: FAILED. 7 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

error: test failed, to rerun pass `-p made --lib`
error: 1 target failed:
    `-p made --lib`
Error: cargo test failed
"
        )
    }

    fn named(output: &str) -> wf::anyhow::Result<Vec<String>> {
        let RedBase::Compare(names) =
            RedBase::read(Some(COMPARE)).map_err(wf::anyhow::Error::msg)?
        else {
            wf::anyhow::bail!("compare must hold a pattern");
        };
        Ok(names.named_in(output.as_bytes())?)
    }

    #[test]
    fn the_pattern_names_each_failing_test_once_and_nothing_else() -> wf::anyhow::Result<()> {
        assert_eq!(
            named(&gate_output(&["tests::first_made_up", "second_made_up"]))?,
            ["second_made_up", "tests::first_made_up"]
        );
        assert_eq!(
            named(
                "test tests::refuses - should panic ... FAILED\n---- tests::refuses stdout ----\n"
            )?,
            ["tests::refuses"]
        );
        assert_eq!(
            named(
                "a child said test tests::muddled ... FAILED\n---- tests::muddled stdout ----\n"
            )?,
            ["tests::muddled"],
            "Name a test by its captured output too, since a child process can write into its result line"
        );
        Ok(())
    }

    #[test]
    fn a_build_error_or_a_lint_has_no_name_so_it_stays_strict() -> wf::anyhow::Result<()> {
        for output in [
            BUILD_ERROR,
            "Diff in /w/src/lib.rs:1:\nError: cargo fmt found unformatted code: run cargo fmt --all\n",
            "xtask check: comment lint\nsrc/lib.rs:1\nError: say it in code\n",
        ] {
            assert!(named(output)?.is_empty(), "{output}");
        }
        Ok(())
    }

    #[test]
    fn only_the_failure_the_unit_adds_is_new() -> wf::anyhow::Result<()> {
        let base = named(&gate_output(&["a"]))?;
        let mut added = named(&gate_output(&["a", "b"]))?;
        added.retain(|name| !base.contains(name));
        assert_eq!(added, ["b"]);
        Ok(())
    }

    #[test]
    fn a_test_binary_that_crashes_is_a_failure_of_its_own() -> wf::anyhow::Result<()> {
        let base = named(&gate_output(&["a"]))?;
        for binary in [
            "/w/target/debug/deps/made-0123456789abcdef",
            "/w/target/debug/build/made/0123456789abcdef/out/made-0123456789abcdef",
        ] {
            let mut crashed = named(&format!(
                "{}error: test failed, to rerun pass `--test made`\n\nCaused by:\n  process didn't exit successfully: `{binary}` (signal: 6, SIGABRT: process abort signal)\n",
                gate_output(&["a"])
            ))?;
            crashed.retain(|name| !base.contains(name));
            assert_eq!(
                crashed.len(),
                1,
                "The crash of {binary} names no test, so without a name of its own it hides behind the base's failures: {crashed:?}"
            );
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
