use std::process::ExitCode;

use wf::guard::{Advice, Answer, CommandLine, Example, Examples, Guard, Pattern};
use wf::{Factory, Hand, MustRunTests, RunCheck, SignedDuration, json};

const WEEK_PAGE: &str = "week-page";

struct KeptForAMonth;

impl facts::Keeping for KeptForAMonth {
    const FIGURES: &'static [facts::Figures] = &[mining::FIGURES];
    const FORGET_AFTER: Option<SignedDuration> = Some(SignedDuration::from_hours(30 * 24));
    const WEEK: &'static [facts::Section] = &[facts::Section {
        name: "added by the factory",
        tell: earlier_weeks,
    }];
}

fn earlier_weeks(weeks: &facts::Weeks<'_>) -> anyhow::Result<facts::SectionTold> {
    Ok(facts::SectionTold {
        whole: json!({"earlier_weeks": weeks.opened.before.len()}),
        ..facts::SectionTold::default()
    })
}

fn write_the_week_page(hand: &mut Hand<'_>) -> Result<(), String> {
    let page = facts::week_page::<KeptForAMonth, _>(hand).map_err(|why| format!("{why:#}"))?;
    std::fs::write(hand.state_dir().join("week.txt"), page).map_err(|why| why.to_string())
}

fn main() -> ExitCode {
    let factory =
        facts::register_with::<KeptForAMonth>(Factory::new("facts-factory"), &[recaps::CHECKS])
            .operator_check(gate())
            .guard(no_stash())
            .guard(made_file())
            .guard(no_fold())
            .tool(facts::find_tool())
            .every(
                WEEK_PAGE,
                SignedDuration::from_hours(7 * 24),
                write_the_week_page,
            );
    let factory = if std::env::var_os("FACTS_READS_THE_CHECKOUT").is_some() {
        factory.script_tools("./tools/session").reads_wf_toml()
    } else {
        factory
    };
    factory.main(wf::revision!())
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
