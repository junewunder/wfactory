use super::build::Executable;
use super::managers::Managers;
use super::pool::{self, Ended, Ran, Shape};
use super::silence::Silence;

const AT_MOST: usize = 3;
pub const ONE_PASSED: &str = "test result: ok. 1 passed; ";

#[derive(Debug, Default)]
pub struct FailedAgain {
    pub while_the_manager_answered: bool,
}

struct Alone {
    passed: bool,
    silences: Vec<Silence>,
}

pub fn forgive_what_passes_alone(
    ran: &mut [Ran<'_>],
    docs_passed: bool,
    shape: &Shape,
    managers: &Managers,
    say: &mut dyn FnMut(&str),
) -> FailedAgain {
    let mut failed_again = FailedAgain::default();
    if !docs_passed || !is_worth_a_rerun(ran) {
        return failed_again;
    }
    for ran in ran {
        let Ended::Failed(names) = &mut ran.ended else {
            continue;
        };
        let executable = ran.executable;
        let flaky: Vec<String> = names
            .extract_if(.., |name| {
                let again = run_alone(executable, name, shape, managers, say);
                failed_again.while_the_manager_answered |=
                    !again.passed && again.silences.is_empty();
                ran.silences.extend(again.silences);
                again.passed
            })
            .collect();
        ran.output = reworded(&ran.output, &flaky, names.is_empty());
        if names.is_empty() {
            ran.ended = Ended::Passed;
            say(&super::in_full(ran));
        }
    }
    failed_again
}

fn is_worth_a_rerun(ran: &[Ran<'_>]) -> bool {
    let mut failed = 0;
    for ran in ran {
        match &ran.ended {
            Ended::Passed => {}
            Ended::Failed(names) => failed += names.len(),
            Ended::Crashed(_) | Ended::PastItsLimit(_) => return false,
        }
    }
    (1..=AT_MOST).contains(&failed)
}

fn run_alone(
    executable: &Executable,
    name: &str,
    shape: &Shape,
    managers: &Managers,
    say: &mut dyn FnMut(&str),
) -> Alone {
    let again = pool::run(executable, &shape.alone(), managers, &["--exact", name]);
    let passed = again.ended == Ended::Passed && again.output.contains(ONE_PASSED);
    if passed {
        say(&format!("flaky test: {name}\n"));
    } else {
        say(&format!(
            "run again alone, {name} did not pass:\n{}",
            super::in_full(&again)
        ));
    }
    Alone {
        passed,
        silences: again.silences,
    }
}

fn reworded(output: &str, flaky: &[String], none_left: bool) -> String {
    let closing_list = output
        .lines()
        .enumerate()
        .filter_map(|(at, line)| (line == "failures:").then_some(at))
        .last();
    let is_listed_as_failed = |at: usize, line: &str| {
        closing_list.is_some_and(|list| at > list)
            && line
                .strip_prefix("    ")
                .is_some_and(|name| flaky.iter().any(|flaky| flaky == name))
    };
    output
        .lines()
        .enumerate()
        .filter(|(at, line)| !is_listed_as_failed(*at, line))
        .map(|(_, line)| {
            let first_run = flaky.iter().find_map(|name| {
                let is_verdict = [
                    format!("test {name} ... FAILED"),
                    format!("test {name} - should panic ... FAILED"),
                ]
                .contains(&line.to_string());
                if is_verdict {
                    Some(format!("first run of {name} failed, and alone it passed"))
                } else if line == format!("---- {name} stdout ----") {
                    Some(format!("first run of {name} wrote:"))
                } else {
                    None
                }
            });
            let line = match line.strip_prefix("test result: FAILED. ") {
                Some(counts) if none_left => format!("first run: {counts}"),
                _ => first_run.unwrap_or_else(|| line.to_string()),
            };
            line + "\n"
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST_RUN: &str = "test a - should panic ... FAILED\ntest a::b ... FAILED\n\nfailures:\n\n---- a stdout ----\nwhy a:\n    a\n---- a::b stdout ----\nwhy b\n\nfailures:\n    a\n    a::b\n\ntest result: FAILED. 0 passed; 2 failed; 0 ignored\n";

    #[test]
    fn only_the_tests_that_passed_alone_lose_the_words_a_reader_counts_failures_by() {
        let one = reworded(FIRST_RUN, &[String::from("a")], false);
        assert_eq!(
            one,
            FIRST_RUN
                .replace(
                    "test a - should panic ... FAILED",
                    "first run of a failed, and alone it passed"
                )
                .replace("---- a stdout ----", "first run of a wrote:")
                .replace("failures:\n    a\n", "failures:\n")
        );
        let both = reworded(FIRST_RUN, &["a", "a::b"].map(String::from), true);
        assert!(
            !both.contains("FAILED") && !both.contains(" stdout ----"),
            "{both}"
        );
        assert!(both.contains("failures:\n\nfirst run: "), "{both}");
        assert!(both.contains("why a:\n    a\n") && both.contains("why b\n"));
    }
}
