use super::{Joint, Part, Pipeline, Ran, Simple, Variables, everything_ran, parts, program_of};

const STEERS: [&str; 14] = [
    "if", "then", "else", "elif", "while", "until", "for", "do", "case", "select", "function",
    "coproc", "{", "!",
];
const LEAVES_EARLY: [&str; 3] = ["exit", "return", "trap"];
const STOPS_AT_A_FAILURE: &str = "set";
const ONLY_PREPARES: [&str; 6] = ["cd", "pushd", "export", "unset", "echo", "true"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToldByExit {
    pub ran: Ran,
    pub zero_means_it_passed: bool,
    pub other_means_it_failed: bool,
}

pub fn told_by_exit(command: &str) -> Vec<ToldByExit> {
    let found = parts(command);
    let parts = &found.parts;
    let simples = || parts.iter().flat_map(|part| &part.pipeline.commands);
    let runs_in_order = !found.grouped
        && !simples().any(|simple| simple.steers() || simple.is_one_of(&LEAVES_EARLY));
    let goes_on_after_a_failure = !simples().any(|simple| simple.is_one_of(&[STOPS_AT_A_FAILURE]));
    let mut variables = Variables::new();
    let mut told = Vec::new();
    for (n, part) in parts.iter().enumerate() {
        let itself = runs_in_order && !part.piped;
        let zero = itself && was_reached(&parts[..n]) && zero_needs_all_of(&parts[n..]);
        let other = itself
            && goes_on_after_a_failure
            && n + 1 == parts.len()
            && part.then != Joint::Background
            && only_prepared_for(&parts[..n]);
        for simple in &part.pipeline.commands {
            let (direct, assigned) = simple.ran(&variables);
            let alone = Pipeline {
                text: String::new(),
                commands: vec![simple.clone()],
            };
            let everything = everything_ran(&[alone], variables.clone());
            told.extend(everything.into_iter().enumerate().map(|(nth, ran)| {
                let is_direct = nth == 0 && direct.is_some();
                ToldByExit {
                    ran,
                    zero_means_it_passed: is_direct && zero,
                    other_means_it_failed: is_direct && other,
                }
            }));
            if direct.is_none() {
                variables = assigned;
            }
        }
    }
    told
}

fn chained_before(before: &[Part]) -> impl Iterator<Item = &Part> {
    before
        .iter()
        .rev()
        .take_while(|part| matches!(part.then, Joint::And | Joint::Or))
}

fn was_reached(before: &[Part]) -> bool {
    chained_before(before).all(|part| part.then == Joint::And)
}

fn zero_needs_all_of(from_it_on: &[Part]) -> bool {
    from_it_on.split_last().is_some_and(|(last, chained)| {
        last.then != Joint::Background && chained.iter().all(|part| part.then == Joint::And)
    })
}

fn only_prepared_for(before: &[Part]) -> bool {
    chained_before(before).all(|part| {
        part.then == Joint::And
            && !part.piped
            && part.pipeline.commands.iter().all(Simple::prepares)
    })
}

impl Simple {
    fn steers(&self) -> bool {
        self.words
            .first()
            .is_some_and(|word| !word.quoted && STEERS.contains(&word.text.as_str()))
    }

    fn is_one_of(&self, programs: &[&str]) -> bool {
        self.command_words()
            .first()
            .is_some_and(|word| programs.contains(&program_of(word).as_str()))
    }

    fn prepares(&self) -> bool {
        let only_assigns = self.command_words().is_empty()
            && self.words.iter().all(|word| word.substitutions.is_empty());
        only_assigns || self.is_one_of(&ONLY_PREPARES)
    }
}

#[cfg(test)]
mod tests {
    use super::told_by_exit;

    #[derive(Debug, PartialEq, Eq)]
    struct Tells {
        pass: bool,
        failure: bool,
    }

    const BOTH: Tells = Tells {
        pass: true,
        failure: true,
    };
    const ONLY_A_PASS: Tells = Tells {
        pass: true,
        failure: false,
    };
    const NOTHING: Tells = Tells {
        pass: false,
        failure: false,
    };

    fn of_make(command: &str) -> Tells {
        let told: Vec<_> = told_by_exit(command)
            .into_iter()
            .filter(|told| told.ran.program == "make")
            .collect();
        let [told] = told.as_slice() else {
            panic!("{command:?} does not run make once: {told:?}");
        };
        Tells {
            pass: told.zero_means_it_passed,
            failure: told.other_means_it_failed,
        }
    }

    #[test]
    fn a_command_that_decides_the_shells_exit_is_told_by_it() {
        for command in [
            "make check",
            "make check > out.txt 2>&1",
            "make check;",
            "cd sub && make check",
            "A=1 make check",
            "timeout 600 make check",
            "ls | wc -l; make check",
            "ls || true; make check",
            "server & make check",
            "echo 'a | b'; make check",
        ] {
            assert_eq!(of_make(command), BOTH, "{command}");
        }
    }

    #[test]
    fn a_pipe_hides_how_a_command_ended() {
        for command in [
            "make check | tail -5",
            "make check 2>&1 | tail -5",
            "make check |& tail -5",
            "make check |\n tail -5",
            "yes | make check",
            "cd sub && make check | tee out.txt",
        ] {
            assert_eq!(of_make(command), NOTHING, "{command}");
        }
    }

    #[test]
    fn a_chain_that_succeeded_ran_each_part_and_one_that_failed_does_not_say_which() {
        for command in [
            "make check && ls",
            "ls && make check",
            "A=$(ls) && make check",
            "set -e; ls; make check",
        ] {
            assert_eq!(of_make(command), ONLY_A_PASS, "{command}");
        }
    }

    #[test]
    fn what_comes_after_or_around_a_command_can_hide_how_it_ended() {
        for command in [
            "make check; ls",
            "make check || true",
            "make check || true; ls",
            "test -f out || make check",
            "make check &",
            "make check & wait",
            "(make check)",
            "out=$(make check)",
            "echo \"$(make check)\"",
            "bash -c 'make check'",
            "if make check; then ls; fi",
            "if test -f out; then make check; fi",
            "! make check",
            "for n in 1 2; do make check; done",
            "make check > >(tee out.txt)",
            "test -f out && exit 0; make check",
        ] {
            assert_eq!(of_make(command), NOTHING, "{command}");
        }
    }
}
