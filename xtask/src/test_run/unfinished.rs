use std::collections::BTreeSet;
use std::fmt;
use std::process::{Command, Stdio};
use std::time::Duration;

const NAMED: usize = 10;
const IS_A_TEST: &str = ": test";
const LONG: &str = " has been running for over ";
const VERDICTS: [&str; 3] = ["ok", "FAILED", "ignored"];

#[derive(Debug, PartialEq, Eq)]
pub struct Unfinished {
    pub after: Duration,
    pub tests: Vec<String>,
}

impl fmt::Display for Unfinished {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "still running after {:?}, so it was ended", self.after)?;
        if self.tests.is_empty() {
            return Ok(());
        }
        let named = self.tests.iter().take(NAMED).cloned().collect::<Vec<_>>();
        write!(f, " with these tests not finished: {}", named.join(", "))?;
        match self.tests.len() - named.len() {
            0 => Ok(()),
            more => write!(f, " and {more} more"),
        }
    }
}

pub fn not_finished(listed: &str, output: &str) -> Vec<String> {
    let ended = ended_in(output);
    let long: BTreeSet<&str> = output
        .lines()
        .filter_map(|line| Some(line.strip_prefix("test ")?.split_once(LONG)?.0))
        .collect();
    let mut left: Vec<&str> = listed
        .lines()
        .filter_map(|line| line.strip_suffix(IS_A_TEST))
        .chain(long.iter().copied())
        .filter(|test| !ended.contains(test))
        .collect();
    left.sort_by_key(|test| (!long.contains(test), *test));
    left.dedup();
    left.into_iter().map(String::from).collect()
}

fn ended_in(output: &str) -> BTreeSet<&str> {
    let mut ended = BTreeSet::new();
    let mut begun = None;
    for line in output.lines() {
        let named = line
            .strip_prefix("test ")
            .and_then(|rest| rest.split_once(" ... "));
        let said = match named {
            Some((name, said)) => {
                begun = Some(name.strip_suffix(" - should panic").unwrap_or(name));
                said
            }
            None => line,
        };
        if VERDICTS
            .iter()
            .any(|verdict| said == *verdict || said.starts_with(&format!("{verdict}, ")))
        {
            ended.extend(begun.take());
        }
    }
    ended
}

pub fn end_with_its_children(pid: u32) {
    let processes = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,pgid="])
        .stdin(Stdio::null())
        .output()
        .map(|ran| String::from_utf8_lossy(&ran.stdout).into_owned())
        .unwrap_or_default();
    let ending = of_its_group(&processes, pid);
    let _ = Command::new("kill")
        .arg("-KILL")
        .args(ending.iter().map(u32::to_string))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn of_its_group(processes: &str, pid: u32) -> Vec<u32> {
    let processes: Vec<[u32; 3]> = processes
        .lines()
        .filter_map(|line| {
            let numbers: Vec<u32> = line
                .split_whitespace()
                .filter_map(|number| number.parse().ok())
                .collect();
            numbers.try_into().ok()
        })
        .collect();
    let group = processes.iter().find(|[of, ..]| *of == pid);
    let mut found = vec![pid];
    let mut at = 0;
    while let Some(parent) = found.get(at).copied() {
        for [child, of, in_group] in &processes {
            let same_group = group.is_some_and(|[.., group]| group == in_group);
            if *of == parent && same_group && !found.contains(child) {
                found.push(*child);
            }
        }
        at += 1;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTED: &str = "a: test\nb: test\nc::d: test\ne: test\nf: test\nspeed: benchmark\n";

    #[test]
    fn a_test_with_no_verdict_is_unfinished_and_one_said_to_run_long_comes_first() {
        let output = "running 5 tests\ntest a ... ok\ntest b - should panic ... a child wrote here\nFAILED\ntest e has been running for over 60 seconds\ntest f ... ignored, needs a disk\n";
        assert_eq!(not_finished(LISTED, output), ["e", "c::d"]);
        assert_eq!(not_finished("", output), ["e"]);
    }

    #[test]
    fn with_one_thread_the_name_written_before_its_test_ran_is_no_verdict() {
        assert_eq!(
            not_finished(LISTED, "test a ... ok\ntest b ... "),
            ["b", "c::d", "e", "f"]
        );
    }

    #[test]
    fn at_most_ten_unfinished_tests_are_named_and_the_rest_counted() {
        let unfinished = |count| Unfinished {
            after: Duration::from_secs(600),
            tests: (0..count).map(|nth| format!("t{nth}")).collect(),
        };
        assert_eq!(
            unfinished(0).to_string(),
            "still running after 600s, so it was ended"
        );
        assert!(unfinished(10).to_string().ends_with("t8, t9"));
        assert!(unfinished(12).to_string().ends_with("t9 and 2 more"));
    }

    #[test]
    fn a_process_that_left_the_group_to_clean_up_after_it_is_spared() {
        let processes = "1 0 1\n10 1 7\n11 10 7\n12 11 7\n13 10 13\n14 1 7\n";
        assert_eq!(of_its_group(processes, 10), [10, 11, 12]);
    }
}
