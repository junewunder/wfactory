use wf::guard::Advice;
use wf::report::shell::Ran;

use super::launchers::launched_by;

const SAYS_SO_IN_FULL: [&str; 4] = [
    "--update-snapshots",
    "--updateSnapshot",
    "--update-snapshot",
    "--snapshot-update",
];
const IN_SHORT: &str = "-u";
const COMPARES_SNAPSHOTS: [&str; 7] = [
    "ava",
    "jest",
    "playwright",
    "py.test",
    "pytest",
    "react-scripts",
    "vitest",
];
const RUNS_A_FILE_OR_MODULE: [&str; 3] = ["node", "python", "python3"];
const VITEST: &str = "vitest";
const VITEST_IN_FULL: &str = "--update";
const PYTHONS: [&str; 2] = ["py.test", "pytest"];
const RUNS_THE_PROJECTS_TESTS: [&str; 4] = ["bun", "npm", "pnpm", "yarn"];
const TEST: [&str; 2] = ["test", "t"];
const TEST_OF_A_KIND: &str = "test:";
const INSTA: &str = "insta";
const CARGO: &str = "cargo";
const CARGO_INSTA: &str = "cargo-insta";
const ACCEPT: &str = "accept";
const ACCEPT_AS_IT_TESTS: [&str; 2] = ["--accept", "--accept-unseen"];
const ONLY_ONE: &str = "--snapshot";

pub fn accepts_all(ran: &Ran) -> bool {
    let args: Vec<&str> = ran.args.iter().map(String::as_str).collect();
    insta_accepts(&ran.program, &args) || a_runner_accepts(&ran.program, &args)
}

fn insta_accepts(program: &str, args: &[&str]) -> bool {
    let mut words = args
        .iter()
        .filter(|arg| !arg.starts_with(['-', '+']))
        .copied()
        .skip_while(|word| program == CARGO_INSTA && *word == INSTA);
    let is_insta = program == CARGO_INSTA || program == CARGO && words.next() == Some(INSTA);
    let has = |flag: &str| args.iter().any(|arg| arg.split('=').next() == Some(flag));
    is_insta
        && match words.next() {
            Some(ACCEPT) => !has(ONLY_ONE),
            Some(does) if TEST.contains(&does) => ACCEPT_AS_IT_TESTS.iter().any(|flag| has(flag)),
            _ => false,
        }
}

fn a_runner_accepts(program: &str, args: &[&str]) -> bool {
    let launched = launched_by(program, args);
    let behind_a_launcher = if launched.is_some() || RUNS_A_FILE_OR_MODULE.contains(&program) {
        args
    } else {
        &[]
    };
    let runner = [program]
        .iter()
        .chain(behind_a_launcher)
        .copied()
        .find(|word| COMPARES_SNAPSHOTS.contains(word));
    let runs_the_projects_tests = RUNS_THE_PROJECTS_TESTS.contains(&program)
        && launched
            .and_then(<[&str]>::first)
            .is_some_and(|script| TEST.contains(script) || script.starts_with(TEST_OF_A_KIND));
    if runner.is_none() && !runs_the_projects_tests {
        return false;
    }
    let is_pythons = runner.is_some_and(|runner| PYTHONS.contains(&runner));
    args.iter().any(|arg| {
        SAYS_SO_IN_FULL.contains(&arg.split('=').next().unwrap_or(arg))
            || *arg == IN_SHORT && !is_pythons
            || *arg == VITEST_IN_FULL && runner == Some(VITEST)
    })
}

pub fn advice() -> Advice {
    Advice {
        reason: String::from(
            "This accepts every changed snapshot at once, the wrong ones among them, so the tests that compare them pass whatever changed.",
        ),
        instead: String::from(
            "Read the diff of the snapshots, take back each change that was not meant, and tell the person in your answer which snapshots changed and why.",
        ),
    }
}
