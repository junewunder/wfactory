use crate::{clean, read_whole};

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

pub fn verdict(output: &[u8]) -> std::io::Result<Option<Verdict>> {
    let shown = read_whole(output)?.map_or(0, |read| {
        let named = u64::try_from(read.what_failed.failures.len()).unwrap_or(u64::MAX);
        named.saturating_add(read.failed_without_a_name)
    });
    let lines = Lines::of(output);
    let counted = lines.most_errors_counted.unwrap_or(0);
    Ok(if shown > 0 || lines.gave_up {
        let failures = Some(shown.max(counted)).filter(|failures| *failures > 0);
        Some(Verdict::Failed { failures })
    } else if lines.tests_passed {
        Some(Verdict::TestsPassed)
    } else {
        lines.built.then_some(Verdict::Built)
    })
}

impl Lines {
    fn of(output: &[u8]) -> Lines {
        let mut lines = Lines::default();
        for line in output
            .split(|byte| *byte == b'\n')
            .flat_map(clean::lines_in)
        {
            if CARGO_GAVE_UP.iter().any(|begins| line.starts_with(begins))
                || names_failed_targets(&line)
            {
                lines.gave_up = true;
                lines.most_errors_counted = lines.most_errors_counted.max(errors_counted(&line));
            }
            lines.tests_passed |= line.starts_with(TESTS_PASSED);
            lines.built |= line.starts_with(' ') && line.trim_start().starts_with(BUILT);
        }
        lines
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
