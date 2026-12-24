use std::path::Path;
use std::process::Command;

use wf::RunCheck;

use crate::chosen_tests::{RunAs, but_tests};

pub const OBSERVED: &str = "base_runs_chosen_tests";
const VERBS: &str = "xtask/src/main.rs";
const VERB_WITHOUT_THE_TESTS: &str = "\"quick\"";
const LINTS_AND_CLIPPY: &str = include_str!("lints_and_clippy.sh");
const ONE_TARGET: &str = include_str!("one_target.sh");

pub fn runs_chosen_tests(repo: &Path, base: &str) -> Result<bool, String> {
    let output = Command::new("git")
        .current_dir(repo)
        .args(["show", "--end-of-options"])
        .arg(format!("{base}:{VERBS}"))
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    Ok(output.status.success()
        && String::from_utf8_lossy(&output.stdout).contains(VERB_WITHOUT_THE_TESTS))
}

pub fn run_as() -> RunAs {
    RunAs {
        but_tests: RunCheck {
            command: ["sh", "-c", LINTS_AND_CLIPPY].map(String::from).into(),
            ..but_tests()
        },
        a_target: ["sh", "-c", ONE_TARGET, "one_target"]
            .map(String::from)
            .into(),
    }
}

#[cfg(test)]
mod tests;
