use std::process::ExitCode;

use wf::guard::{Advice, Answer, CommandLine, Example, Examples, Guard, Pattern};
use wf::{Factory, MustRunTests, RunCheck, SignedDuration};

struct KeptForAMonth;

impl facts::Keeping for KeptForAMonth {
    const FORGET_AFTER: Option<SignedDuration> = Some(SignedDuration::from_hours(30 * 24));
}

fn main() -> ExitCode {
    facts::register_with::<KeptForAMonth>(Factory::new("facts-factory"), &[recaps::CHECKS])
        .owner_check(gate())
        .guard(no_stash())
        .guard(made_file())
        .guard(no_fold())
        .tool(facts::find_tool())
        .main(wf::revision!())
}

fn gate() -> RunCheck {
    RunCheck {
        name: String::from("gate"),
        command: ["make", "gate"].map(String::from).to_vec(),
        time_limit: SignedDuration::from_mins(1),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}

fn guard(name: &str, answer: Answer, stops: Pattern, (reason, instead): (&str, &str)) -> Guard {
    Guard {
        name: String::from(name),
        stops,
        answer,
        advice: Advice {
            reason: String::from(reason),
            instead: String::from(instead),
        },
        examples: Examples::default(),
        looks_again: None,
        follows_commands: None,
        after_the_call: None,
        at_git: None,
    }
}

fn no_stash() -> Guard {
    let stops = Pattern::Runs(vec![CommandLine::new("git", &["stash"])]);
    let words = (
        "Every work tree of the repository shares the stash.",
        "Keep the work on a branch of your own: `git switch -c NAME`.",
    );
    Guard {
        examples: Examples {
            stopped: vec![Example::runs("git stash push -m wip")],
            let_through: vec![Example::runs("git switch -c wip")],
        },
        ..guard("no-stash", Answer::Refuse, stops, words)
    }
}

fn made_file() -> Guard {
    let stops = Pattern::Edits(vec![String::from("made.txt")]);
    let words = (
        "made.txt is made from source.txt.",
        "Change source.txt and make it again.",
    );
    Guard {
        examples: Examples {
            stopped: vec![Example::edits("made.txt")],
            let_through: vec![Example::edits("source.txt")],
        },
        ..guard("made-file", Answer::Warn, stops, words)
    }
}

fn no_fold() -> Guard {
    let stops = Pattern::Runs(vec![CommandLine::new("fold", &["--wet"])]);
    let words = ("Wet paper tears.", "Fold it without --wet.");
    Guard {
        examples: Examples {
            stopped: vec![Example::runs("fold --wet a")],
            let_through: vec![Example::runs("fold a")],
        },
        ..guard("no-fold", Answer::Refuse, stops, words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_guard_is_right_about_its_own_examples() {
        let guards = [no_stash(), made_file(), no_fold()];
        assert_eq!(wf::guard::faults(&guards), [""; 0]);
    }
}
