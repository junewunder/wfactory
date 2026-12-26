use std::io::BufRead;

use crate::{WhatFailed, read_whole_and_see};

const TESTS_PASSED: &str = "test result: ok. ";
const BUILT: &str = "Finished ";
const CARGO_GAVE_UP: [&str; 5] = [
    "error: could not compile `",
    "error: aborting due to ",
    "error: test failed, to rerun pass ",
    "error: doctest failed, to rerun pass ",
    "error: could not document `",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Failed { failures: Option<u64> },
    TestsPassed,
    Built,
}

#[derive(Default)]
struct Lines {
    gave_up: bool,
    most_errors_counted: Option<u64>,
    tests_passed: bool,
    built: bool,
}

pub fn verdict(output: impl BufRead) -> std::io::Result<Option<Verdict>> {
    let (_, verdict) = read_with_verdict(output)?;
    Ok(verdict)
}

pub fn read_with_verdict(
    output: impl BufRead,
) -> std::io::Result<(Option<WhatFailed>, Option<Verdict>)> {
    let mut lines = Lines::default();
    let read = read_whole_and_see(output, |line| lines.line(line))?;
    let shown = read.as_ref().map_or(0, |read| {
        let named = u64::try_from(read.what_failed.failures.len()).unwrap_or(u64::MAX);
        named.saturating_add(read.failed_without_a_name)
    });
    let verdict = lines.verdict_with(shown);
    Ok((read.map(|read| read.what_failed), verdict))
}

impl Lines {
    fn verdict_with(&self, shown: u64) -> Option<Verdict> {
        let counted = self.most_errors_counted.unwrap_or(0);
        if shown > 0 || self.gave_up {
            let failures = Some(shown.max(counted)).filter(|failures| *failures > 0);
            Some(Verdict::Failed { failures })
        } else if self.tests_passed {
            Some(Verdict::TestsPassed)
        } else {
            self.built.then_some(Verdict::Built)
        }
    }

    fn line(&mut self, line: &str) {
        if CARGO_GAVE_UP.iter().any(|begins| line.starts_with(begins)) || names_failed_targets(line)
        {
            self.gave_up = true;
            self.most_errors_counted = self.most_errors_counted.max(errors_counted(line));
        }
        self.tests_passed |= line.starts_with(TESTS_PASSED);
        self.built |= line.starts_with(' ') && line.trim_start().starts_with(BUILT);
    }
}

fn names_failed_targets(line: &str) -> bool {
    line.strip_prefix("error: ")
        .and_then(|said| said.trim_end().split_once(' '))
        .is_some_and(|(count, what)| {
            count.parse::<u64>().is_ok() && ["target failed:", "targets failed:"].contains(&what)
        })
}

fn errors_counted(line: &str) -> Option<u64> {
    let (_, counted) = line.split_once(" due to ")?;
    let (count, what) = counted.split_once(' ')?;
    what.starts_with("previous error")
        .then(|| count.parse().ok())
        .flatten()
}
