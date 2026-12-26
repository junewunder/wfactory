use wf::guard::{Advice, AfterTheCall, Answer, Asked, Example, Examples, Guard, Pattern, WhatRan};
use wf::report::shell::git::skips_the_hooks;

use crate::git_words::subcommand;

pub fn guard() -> Guard {
    Guard {
        name: String::from("no-verify"),
        stops: Pattern::Where(runs_git_without_its_hooks),
        answer: Answer::Warn,
        advice: Advice {
            reason: String::from(
                "--no-verify skips the repository's git hooks, and with them the checks that find a mistake before others get it.",
            ),
            instead: String::from(
                "Run git without it, and fix what a failing hook names. If a hook is itself broken, tell the person you work for before you skip it.",
            ),
        },
        examples: Examples {
            stopped: [
                "git commit --no-verify -m 'Fix the login'",
                "git commit -anm 'Fix the login'",
                "cd a && git push --no-verify",
                "git -C a push origin HEAD --no-verify",
                "bash -c 'git push --no-verify'",
                "!(git push --no-verify)",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git push",
                "git push -n",
                "git commit -m 'Say when --no-verify is right'",
                "git commit -m --no-verify",
                "git commit -mn",
                "git commit -uno -m 'Fix the login'",
                "git commit -F - <<'EOF'\nNever run git push --no-verify\nEOF",
                "git commit -m \"$(cat <<'EOF'\nNever run\ngit push --no-verify\nEOF\n)\"",
                "cat > notes.md <<'EOF'\ngit commit --no-verify\nEOF",
                "git log --grep --no-verify",
                "echo git push --no-verify",
                "git commit -m 'Fix the login' -- --no-verify",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: None,
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Tells(WhatRan {
            happened: String::from(
                "--no-verify skipped the repository's git hooks, and with them the checks that find a mistake before others get it.",
            ),
            undo: String::from("Run the hooks now, and mend what they name in a new commit."),
            next_time: String::from(
                "Run git without it, and fix what a failing hook names. If a hook is itself broken, tell the person you work for before you skip it.",
            ),
        })),
        at_git: None,
    }
}

fn runs_git_without_its_hooks(asked: &Asked<'_>) -> bool {
    asked
        .ran()
        .iter()
        .any(|ran| ran.program == "git" && has_the_flag(&ran.args))
}

fn has_the_flag(git_arguments: &[String]) -> bool {
    subcommand(git_arguments).is_some_and(|(name, args)| skips_the_hooks(name, args))
}
