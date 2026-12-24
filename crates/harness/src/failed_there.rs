use std::path::Path;

use wf::{Check, Cx};

use crate::chosen_tests::{CheckedBy, RunAs, target_check};
use crate::issue_work::gate;
use crate::red_base::RedBase;
use crate::test_target;

const FAILED_TEST: &str = "failed test: ";
const HOW_MANY_FAILED: &str = " failed:";
const HEADING: &str = "### The check ";
const CUT_SHORT: char = '…';

pub fn runs_again(cx: &mut Cx<'_>, by: CheckedBy, red_base: &RedBase) {
    let red_base = red_base.clone();
    cx.run_again_what_failed(move |tree, failure| match by {
        CheckedBy::WholeCheck => Vec::new(),
        CheckedBy::ChosenTests => checks(tree, failure, &red_base),
    });
}

fn checks(tree: &Path, failure: &str, red_base: &RedBase) -> Vec<Check> {
    let whole = || vec![Check::Run(gate(red_base))];
    let Some(files) = files_of_every_failed_test(failure) else {
        return whole();
    };
    match test_target::of_files(tree, &files) {
        Ok(targets) => targets
            .iter()
            .map(|target| Check::Run(target_check(target, red_base, &RunAs::default())))
            .collect(),
        Err(why) => {
            tracing::info!(
                name: "handover.failed_tests_have_no_target",
                why,
                "handover.failed_tests_have_no_target"
            );
            whole()
        }
    }
}

fn files_of_every_failed_test(failure: &str) -> Option<Vec<String>> {
    if failure.matches(HEADING).count() > 1 {
        return None;
    }
    let named: Vec<&str> = failure
        .lines()
        .filter_map(|line| line.strip_prefix(FAILED_TEST))
        .collect();
    let said_to_have_failed = failure.lines().rev().find_map(|line| {
        let (_, count) = line.strip_suffix(HOW_MANY_FAILED)?.rsplit_once(' ')?;
        count.parse::<usize>().ok()
    });
    let all_are_named = match said_to_have_failed {
        Some(count) => count == named.len(),
        None => !failure.lines().any(|line| line.starts_with(CUT_SHORT)),
    };
    if named.is_empty() || !all_are_named {
        return None;
    }
    let mut files: Vec<String> = named
        .iter()
        .map(|failed| Some(failed.split_once(": ")?.0.to_owned()))
        .collect::<Option<_>>()?;
    files.sort();
    files.dedup();
    Some(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_FAILED: &str = include_str!("../../../xtask/src/test_run/two_failed.txt");
    const FAILED_LINT: &str = include_str!("../../../xtask/src/failed_lint.txt");
    const HERE: &str = "failed test: crates/harness/tests/three_plans.rs: a";
    const MAIN: &str = "failed test: crates/harness/src/main.rs: b";

    fn commands(failure: &str) -> Vec<String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        checks(&root, failure, &RedBase::Strict)
            .into_iter()
            .map(|check| match check {
                Check::Run(run) => run.command.join(" "),
                Check::MayChange(_) => check.name().to_owned(),
            })
            .collect()
    }

    #[test]
    fn the_targets_of_the_failed_tests_run_again_each_once() {
        let also_here = HERE.replace(": a", ": c");
        assert_eq!(
            commands(&format!(
                "{HEADING}x failed\n\n…cut\nError: tests: 3 failed:\n{HERE}\n{also_here}\n{MAIN}\n"
            )),
            [
                "cargo xtask test -p wfactory --bin wfactory",
                "cargo xtask test -p wfactory --test three_plans"
            ]
        );
        assert_eq!(
            files_of_every_failed_test(TWO_FAILED).unwrap_or_default(),
            ["first/tests/first.rs", "second/tests/second.rs"]
        );
    }

    #[test]
    fn a_failure_whose_tests_are_not_all_known_runs_the_whole_check_again() {
        for failure in [
            String::from(FAILED_LINT),
            String::from("error: could not compile `made` (lib test)"),
            format!("Error: tests: 2 failed:\n{HERE}\n"),
            format!("…st: cut/tests/cut.rs: c\n{HERE}\n"),
            format!("{HEADING}x failed\n{HERE}\n{HEADING}y failed\nerror: a lint\n"),
            String::from("Error: tests: 1 failed:\nfailed test: gone/tests/gone.rs: a\n"),
        ] {
            assert_eq!(commands(&failure), ["cargo xtask check"], "{failure}");
        }
    }
}
