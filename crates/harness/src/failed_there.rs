use std::path::Path;

use lane::STACK_LANDER_STATUS;
use wf::{Check, Cx};

use crate::chosen_tests::{self, CheckedBy, RunAs, but_tests, runs_among_others, target_checks};
use crate::issue_work::gate;
use crate::red_base::RedBase;
use crate::{GATE_STATUS, STACK_QUICK_CHECK, test_target};

const FAILED_TEST: &str = "failed test: ";
const HOW_MANY_FAILED: &str = " failed:";
const HEADING: &str = "### The check ";
const ENDS_THE_NAME: &str = " failed";
const CUT_SHORT: char = '…';
const NOT_ALL_NAMED: &str = "a report does not name every test that failed";
const NO_TEST_NAMED: &str = "a report names no failed test, and the quick check is not what failed";
const NO_TARGET: &str = "a failed test is in a file no test target of this workspace has";

pub fn runs_again(cx: &mut Cx<'_>, by: CheckedBy, red_base: &RedBase) {
    let red_base = red_base.clone();
    cx.run_again_what_failed(move |tree, failure, gate| match by {
        CheckedBy::WholeCheck => Vec::new(),
        CheckedBy::ChosenTests => {
            let in_the_gate = chosen_tests::gated_here(tree);
            checks(tree, failure, &red_base, &in_the_gate, gate)
        }
    });
}

fn checks(
    tree: &Path,
    failure: &str,
    red_base: &RedBase,
    in_the_gate: &[String],
    gated_with: &[Check],
) -> Vec<Check> {
    let (again, targets) = match what_failed(failure) {
        Again::Known { quick_check, files } if !files.is_empty() => {
            match test_target::of_files(tree, &files) {
                Ok(mut targets) => {
                    targets.retain(|target| !runs_among_others(gated_with, target));
                    (Again::Known { quick_check, files }, targets)
                }
                Err(why) => {
                    tracing::info!(
                        name: "handover.failed_tests_have_no_target",
                        why,
                        "handover.failed_tests_have_no_target"
                    );
                    (Again::WholeCheck { why: NO_TARGET }, Vec::new())
                }
            }
        }
        again => (again, Vec::new()),
    };
    tracing::info!(
        name: "handover.runs_again",
        runs = again.name(),
        targets = targets.len(),
        why = again.why(),
        "handover.runs_again"
    );
    match again {
        Again::WholeCheck { .. } => vec![Check::Run(gate(red_base))],
        Again::Known { quick_check, .. } => {
            let left_out: Vec<&str> = targets
                .iter()
                .filter(|target| !in_the_gate.contains(target))
                .map(String::as_str)
                .collect();
            let in_one_job = chosen_tests::takes_several_targets(tree);
            quick_check
                .then(but_tests)
                .into_iter()
                .chain(target_checks(
                    &left_out,
                    in_one_job,
                    red_base,
                    &RunAs::default(),
                ))
                .map(Check::Run)
                .collect()
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Again {
    Known {
        quick_check: bool,
        files: Vec<String>,
    },
    WholeCheck {
        why: &'static str,
    },
}

impl Again {
    fn name(&self) -> &'static str {
        match self {
            Again::Known {
                quick_check: false, ..
            } => "failed_tests",
            Again::Known { files, .. } if files.is_empty() => "quick_check",
            Again::Known { .. } => "quick_check_and_failed_tests",
            Again::WholeCheck { .. } => "whole_check",
        }
    }

    fn why(&self) -> Option<&'static str> {
        match self {
            Again::Known { .. } => None,
            Again::WholeCheck { why } => Some(why),
        }
    }
}

fn what_failed(failure: &str) -> Again {
    let reports = reports_in(failure);
    let mut quick_check = false;
    let mut files = Vec::new();
    for (at, report) in reports.iter().enumerate() {
        let is_told_elsewhere = |line: &str| {
            reports
                .iter()
                .enumerate()
                .any(|(other, report)| other != at && report.text.contains(line))
        };
        match report.says(is_told_elsewhere) {
            Says::QuickCheckFailed => quick_check = true,
            Says::TestsFailedIn(named) => files.extend(named),
            Says::NoFailureOfItsOwn => {}
            Says::NotAllThatFailed { why } => return Again::WholeCheck { why },
        }
    }
    if !quick_check && files.is_empty() {
        return Again::WholeCheck { why: NO_TEST_NAMED };
    }
    files.sort();
    files.dedup();
    Again::Known { quick_check, files }
}

enum Says {
    QuickCheckFailed,
    TestsFailedIn(Vec<String>),
    NoFailureOfItsOwn,
    NotAllThatFailed { why: &'static str },
}

struct Report<'a> {
    check: Option<&'a str>,
    text: &'a str,
}

fn reports_in(failure: &str) -> Vec<Report<'_>> {
    let mut begins = vec![0];
    let mut at = 0;
    for line in failure.split_inclusive('\n') {
        if at > 0 && line.starts_with(HEADING) {
            begins.push(at);
        }
        at += line.len();
    }
    let ends = begins.iter().skip(1).copied().chain([failure.len()]);
    begins
        .iter()
        .zip(ends)
        .map(|(begin, end)| Report::read(&failure[*begin..end]))
        .filter(|report| report.check.is_some() || !report.text.trim().is_empty())
        .collect()
}

impl<'a> Report<'a> {
    fn read(whole: &'a str) -> Report<'a> {
        let Some(headed) = whole.strip_prefix(HEADING) else {
            return Report {
                check: None,
                text: whole,
            };
        };
        let (heading, text) = headed.split_once('\n').unwrap_or((headed, ""));
        Report {
            check: heading.rsplit_once(ENDS_THE_NAME).map(|(name, _)| name),
            text,
        }
    }

    fn says(&self, is_told_elsewhere: impl Fn(&str) -> bool) -> Says {
        if self.is_of_the_quick_check() {
            return Says::QuickCheckFailed;
        }
        let named: Vec<&str> = self
            .text
            .lines()
            .filter_map(|line| line.strip_prefix(FAILED_TEST))
            .collect();
        let said_to_have_failed = self.text.lines().rev().find_map(|line| {
            let (_, count) = line.strip_suffix(HOW_MANY_FAILED)?.rsplit_once(' ')?;
            count.parse::<usize>().ok()
        });
        if named.is_empty() && said_to_have_failed.is_none() {
            let shows_an_error_of_its_own = self
                .text
                .lines()
                .any(|line| is_an_error(line) && !is_told_elsewhere(line.trim()));
            return if self.check == Some(GATE_STATUS) && !shows_an_error_of_its_own {
                Says::NoFailureOfItsOwn
            } else {
                Says::NotAllThatFailed { why: NO_TEST_NAMED }
            };
        }
        let all_are_named = match said_to_have_failed {
            Some(count) => count == named.len(),
            None => !self.text.lines().any(|line| line.starts_with(CUT_SHORT)),
        };
        named
            .iter()
            .map(|failed| Some(failed.split_once(": ")?.0.to_owned()))
            .collect::<Option<_>>()
            .filter(|_| all_are_named)
            .map_or(
                Says::NotAllThatFailed { why: NOT_ALL_NAMED },
                Says::TestsFailedIn,
            )
    }

    fn is_of_the_quick_check(&self) -> bool {
        let failed_there = format!(", and the gate failed there ({STACK_QUICK_CHECK}: ");
        self.check == Some(STACK_LANDER_STATUS)
            && self.text.trim_start().lines().next().is_some_and(|first| {
                first.starts_with("The stack lander merged ") && first.contains(&failed_there)
            })
    }
}

fn is_an_error(line: &str) -> bool {
    let line = line.trim_start().to_ascii_lowercase();
    line.starts_with("error:") || line.starts_with("error[")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::chosen_tests::beside;

    const TWO_FAILED: &str = include_str!("../../../xtask/src/test_run/two_failed.txt");
    const FAILED_LINT: &str = include_str!("../../../xtask/src/failed_lint.txt");
    const HERE: &str = "failed test: crates/harness/tests/three_plans.rs: a";
    const MAIN: &str = "failed test: crates/harness/src/main.rs: b";

    fn commands(failure: &str) -> Vec<String> {
        commands_beside(&[], &[], failure)
    }

    fn commands_beside(in_the_gate: &[&str], gated_with: &[Check], failure: &str) -> Vec<String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let in_the_gate: Vec<String> = in_the_gate.iter().copied().map(String::from).collect();
        checks(&root, failure, &RedBase::Strict, &in_the_gate, gated_with)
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
        let failure = format!(
            "{HEADING}x failed\n\n…cut\nError: tests: 3 failed:\n{HERE}\n{also_here}\n{MAIN}\n"
        );
        assert_eq!(commands(&failure), [BOTH]);
        assert_eq!(
            commands_beside(
                &["-p wfactory --bin wfactory", "-p lane --lib"],
                &[],
                &failure
            ),
            [THREE_PLANS],
            "what the gate runs already is in no second job"
        );
        assert_eq!(
            what_failed(TWO_FAILED),
            Again::Known {
                quick_check: false,
                files: ["first/tests/first.rs", "second/tests/second.rs"]
                    .map(String::from)
                    .into()
            }
        );
    }

    #[test]
    fn a_failed_test_that_the_gate_runs_among_the_five_does_not_run_alone_as_well() {
        let failure =
            format!("Error: tests: 2 failed:\nfailed test: examples/toy/tests/up.rs: a\n{HERE}\n");
        let both = "cargo xtask test -p toy --test up -p wfactory --test three_plans";
        let gate = [but_tests(), beside()].map(Check::Run);
        assert_eq!(commands_beside(&[], &gate, &failure), [THREE_PLANS]);
        assert_eq!(commands_beside(&[], &gate[..1], &failure), [both]);
    }

    #[test]
    fn a_failure_whose_tests_are_not_all_known_runs_the_whole_check_again() {
        for failure in [
            String::from(FAILED_LINT),
            String::from("error: could not compile `made` (lib test)"),
            format!("Error: tests: 2 failed:\n{HERE}\n"),
            format!(
                "Error: tests: 2 failed:\n{HERE}\nrefused: a/tests/a.rs: starts too many services: 6\n"
            ),
            format!("…st: cut/tests/cut.rs: c\n{HERE}\n"),
            format!("{HEADING}x failed\n{HERE}\n{HEADING}y failed\nerror: a lint\n"),
            String::from("Error: tests: 1 failed:\nfailed test: gone/tests/gone.rs: a\n"),
        ] {
            assert_eq!(commands(&failure), ["cargo xtask check"], "{failure}");
        }
    }

    const CHECK: &str = "cargo xtask check";
    const QUICK: &str = "cargo xtask quick";
    const BOTH: &str = "cargo xtask test -p wfactory --bin wfactory -p wfactory --test three_plans";
    const THREE_PLANS: &str = "cargo xtask test -p wfactory --test three_plans";
    const DOES_NOT_COMPILE: &str = "error[E0063]: missing field `whole_file`";

    fn sent_back(check: &str, printed: &str) -> String {
        format!(
            "{HEADING}{STACK_LANDER_STATUS} failed (https://a/pull/1#issuecomment-1)\n\nThe stack lander merged 0a1b onto main at 2c3d, and the gate failed there ({check}: exit 1), so this pull request did not land. What the gate printed:\n\n```text\n{printed}\n```"
        )
    }

    fn noted(note: &str) -> String {
        format!("{HEADING}{GATE_STATUS} failed (https://a/pull/1#issuecomment-2)\n\n{note}")
    }

    #[test]
    fn what_only_the_quick_check_failed_runs_the_quick_check_again() {
        let quick = sent_back(STACK_QUICK_CHECK, DOES_NOT_COMPILE);
        let in_words = noted("Merged onto main this does not compile. Merge main and mend it.");
        let quoted = noted(&format!("It says:\n\n```\n{DOES_NOT_COMPILE}\n```"));
        for failure in [
            quick.clone(),
            format!("{quick}\n\n{in_words}"),
            format!("{in_words}\n\n{quick}"),
            format!("{quick}\n\n{quoted}"),
        ] {
            assert_eq!(commands(&failure), [QUICK], "{failure}");
        }
        let tests_too = sent_back("xtask_check", &format!("Error: tests: 1 failed:\n{HERE}"));
        assert_eq!(
            commands(&format!("{quick}\n\n{tests_too}")),
            [QUICK, THREE_PLANS]
        );
    }

    #[test]
    fn two_reports_of_the_same_failed_tests_run_those_tests_again() {
        let tests = sent_back("xtask_check", &format!("Error: tests: 1 failed:\n{HERE}"));
        for other in [
            noted("it left no description on GitHub, and it has no link"),
            noted("The change that landed meanwhile renamed what this test reads."),
            noted(HERE),
            tests.clone(),
        ] {
            for failure in [format!("{tests}\n\n{other}"), format!("{other}\n\n{tests}")] {
                assert_eq!(commands(&failure), [THREE_PLANS], "{failure}");
            }
        }
    }

    #[test]
    fn a_report_of_another_failure_beside_a_known_one_runs_the_whole_check_again() {
        let known = [
            sent_back(STACK_QUICK_CHECK, DOES_NOT_COMPILE),
            sent_back("xtask_check", &format!("Error: tests: 1 failed:\n{HERE}")),
        ];
        for other in [
            sent_back("xtask_check", "Error: docs lint: AGENTS.md is too long"),
            sent_back("xtask_check", &format!("Error: tests: 2 failed:\n{HERE}")),
            noted("error: a lint"),
            noted("Error: tests: 1 failed:"),
            format!(
                "{HEADING}{STACK_LANDER_STATUS} failed\n\nit left no description on GitHub, and it has no link"
            ),
            format!(
                "{HEADING}another failed\n\nit left no description on GitHub, and it has no link"
            ),
        ] {
            for known in &known {
                let failure = format!("{known}\n\n{other}");
                assert_eq!(commands(&failure), [CHECK], "{failure}");
            }
        }
        assert_eq!(commands(&noted("It does not compile.")), [CHECK]);
    }

    fn comment_on(failed: &[(&str, String)]) -> String {
        let blocks: String = failed
            .iter()
            .map(|(_, test)| {
                format!(
                    "test {test} ... FAILED\n\nfailures:\n\n---- {test} stdout ----\n\nthread '{test}' (7) panicked at src/lib.rs:7:9:\nleft and right differ\n\n\nfailures:\n    {test}\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\n"
                )
            })
            .collect();
        let listed: String = failed
            .iter()
            .map(|(file, test)| format!("{FAILED_TEST}{file}: {test}\n"))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        std::fs::write(
            &output,
            format!(
                "{blocks}Error: tests: {}{HOW_MANY_FAILED}\n{listed}",
                failed.len()
            ),
        )
        .unwrap();
        let printed = lane::output_of_a_failure(&output).unwrap();
        format!("{HEADING}x failed\n\nWhat the gate printed:\n\n```text\n{printed}```\n")
    }

    #[test]
    fn a_list_the_failures_before_it_left_no_room_for_runs_the_whole_check_again() {
        let files = [
            "crates/harness/tests/three_plans.rs",
            "crates/harness/src/main.rs",
        ];
        let failed: Vec<(&str, String)> = (0..20)
            .map(|number| {
                let test = format!("test_{number}_{}", "says_what_it_expects_".repeat(3));
                (files[number / 10], test)
            })
            .collect();

        let cut = comment_on(&failed);
        assert!(!cut.contains("Error: tests: "), "{cut}");
        assert!(cut.contains(&format!("\n{FAILED_TEST}")), "{cut}");
        assert_eq!(commands(&cut), ["cargo xtask check"], "{cut}");

        let whole = comment_on(&failed[8..12]);
        assert_eq!(commands(&whole), [BOTH], "{whole}");
    }
}
