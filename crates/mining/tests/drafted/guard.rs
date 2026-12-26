use wf::guard::{Advice, Answer, CommandLine, Example, Examples, Guard, Pattern};

pub fn guard() -> Guard {
    Guard {
        name: String::from("call-failure-d9ff10c2"),
        stops: Pattern::Runs(vec![CommandLine::new("git", &["push", "--force"])]),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from("This call fails here with: error: forced pushes are off here"),
            instead: String::from("Do what worked next in 3 sessions: Bash: git fetch"),
        },
        examples: Examples {
            stopped: vec![Example::runs("git push --force")],
            let_through: vec![Example::runs("git fetch")],
        },
        looks_again: None,
        follows_commands: None,
        after_the_call: None,
        at_git: None,
    }
}
