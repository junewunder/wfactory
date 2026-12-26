use std::path::{Path, PathBuf};

use super::reading::{Place, RanIn, Sight, Step, is_named_plainly, ran_in_steps, walk_with};
use super::through::ExitOfTheWrapper;
use super::{Joint, Part, Ran, Scope, Simple, parts, program_of};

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
    pub folder: Option<PathBuf>,
    pub zero_means_it_passed: bool,
    pub other_means_it_failed: bool,
}

pub fn told_by_exit(command: &str, folder: Option<&Path>) -> Vec<ToldByExit> {
    let found = parts(command);
    let parts = &found.parts;
    let simples = || parts.iter().flat_map(|part| &part.pipeline.commands);
    let runs_in_order = !found.grouped
        && !simples().any(|simple| simple.steers() || simple.is_one_of(&LEAVES_EARLY));
    let goes_on_after_a_failure = !simples().any(|simple| simple.is_one_of(&[STOPS_AT_A_FAILURE]));
    let zero_means_it_passed = |n: usize| {
        runs_in_order
            && !parts[n].piped
            && was_reached(&parts[..n])
            && zero_needs_all_of(&parts[n..])
    };
    let other_means_it_failed = |n: usize| {
        runs_in_order
            && !parts[n].piped
            && goes_on_after_a_failure
            && n + 1 == parts.len()
            && parts[n].then != Joint::Background
            && only_prepared_for(&parts[..n])
    };
    ran_in_steps(
        parts.iter().map(Step::of),
        Scope::default(),
        folder.map(Path::to_path_buf),
        is_named_plainly,
    )
    .into_iter()
    .map(|found| ToldByExit {
        ran: found.ran_in.ran,
        folder: found.ran_in.folder,
        zero_means_it_passed: found.exit != ExitOfTheWrapper::SaysNothingOfIt
            && found.itself_in_step.is_some_and(zero_means_it_passed),
        other_means_it_failed: found.exit == ExitOfTheWrapper::IsItsOwn
            && found.itself_in_step.is_some_and(other_means_it_failed),
    })
    .collect()
}

const KEEPS_EACH_EXIT: [&str; 3] = ["pipefail", "PIPESTATUS", "pipestatus"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToldByAPipe {
    pub(crate) ran_in: RanIn,
    pub(crate) is_held_by_another: bool,
    pub(crate) exit_given_instead_by: Option<String>,
}

pub(crate) fn told_by_pipes(command: &str, folder: &Path) -> Vec<ToldByAPipe> {
    if !command.contains('|') || KEEPS_EACH_EXIT.iter().any(|word| command.contains(word)) {
        return Vec::new();
    }
    walk_with(
        command,
        Scope::default(),
        folder,
        Sight::of_the_call_alone(),
    )
    .found
    .into_iter()
    .filter(|found| found.ran_in.place == Place::ThisMachine)
    .map(|found| ToldByAPipe {
        is_held_by_another: found.itself_in_step.is_none(),
        ran_in: found.ran_in,
        exit_given_instead_by: found.exit_given_instead_by,
    })
    .collect()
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
    use std::path::Path;

    use super::{told_by_exit, told_by_pipes};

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
        let told: Vec<_> = told_by_exit(command, None)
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
            "flock build.lock make check",
            "sudo make check",
            "systemd-run --user --wait make check",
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

    fn given_instead_of_make(command: &str) -> Vec<Option<String>> {
        told_by_pipes(command, Path::new("/"))
            .into_iter()
            .filter(|told| told.ran_in.ran.program == "make")
            .map(|told| told.exit_given_instead_by)
            .collect()
    }

    #[test]
    fn the_last_program_of_a_pipe_is_named_for_whatever_runs_before_it() {
        for command in [
            "make check | tail -5",
            "make check |& tee out.txt | tail -5",
            "cd /tmp && timeout 600 make check 2>&1 | tail -5; ls",
            "(cd /tmp && make check) 2>&1 | tail -5",
            "{ make check; ls; } | tail -5",
            "for n in 1 2; do make check; done | tail -5",
            "bash -c 'make check' | tail -5",
            "bash -c 'make check | tail -5'",
        ] {
            let given = given_instead_of_make(command);
            assert_eq!(given, [Some(String::from("tail"))], "{command}");
        }
        for command in [
            "ls | tail -5; make check",
            "yes | make check",
            "make check || ls | tail -5",
            "(ls) | tail -5 && make check",
            "{ ls; } | tail -5; make check",
        ] {
            assert_eq!(given_instead_of_make(command), [None], "{command}");
        }
    }

    #[test]
    fn a_pipe_whose_shell_keeps_each_exit_hides_none() {
        for command in [
            "set -o pipefail; make check | tail -5",
            "bash -euo pipefail -c 'make check | tail -5'",
            "make check | tail -5; exit ${PIPESTATUS[0]}",
            "echo 'make check | tail -5'",
        ] {
            assert_eq!(given_instead_of_make(command), [], "{command}");
        }
    }

    #[test]
    fn a_chain_that_succeeded_ran_each_part_and_one_that_failed_does_not_say_which() {
        for command in [
            "make check && ls",
            "ls && make check",
            "A=$(ls) && make check",
            "set -e; ls; make check",
            "flock -n build.lock make check",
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
            "systemd-run --user make check",
            "setsid -f make check",
            "xargs make check",
        ] {
            assert_eq!(of_make(command), NOTHING, "{command}");
        }
    }

    #[test]
    fn a_command_is_told_with_the_folder_it_ran_in_also_when_that_folder_is_gone() {
        for (command, folder) in [
            ("make check", Some("/gone/repo")),
            ("cd web && make check", Some("/gone/repo/web")),
            (
                "cd web; cd ../api && make check",
                Some("/gone/repo/web/../api"),
            ),
            ("cd /elsewhere && make check", Some("/elsewhere")),
            ("(cd web && ls); make check", Some("/gone/repo")),
            ("cd \"$WEB\" && make check", None),
            ("cd - && make check", None),
            ("popd && make check", None),
        ] {
            let told = told_by_exit(command, Some(Path::new("/gone/repo")));
            let make = told.iter().find(|told| told.ran.program == "make").unwrap();
            assert_eq!(make.folder.as_deref(), folder.map(Path::new), "{command}");
        }
    }
}
