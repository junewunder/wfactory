use wf::guard::{Advice, AfterTheCall, Answer, Asked, Example, Examples, Guard, Pattern, WhatRan};

use crate::git_words::subcommand;

const FLAG: &str = "--no-verify";
const ENDS_THE_FLAGS: &str = "--";

struct Subcommand {
    name: &'static str,
    short_for_the_flag: Option<char>,
    letters_taking_a_value: &'static str,
    letters_with_an_optional_value: &'static str,
    long_flags_taking_the_next_word: &'static [&'static str],
}

const RUN_HOOKS: [Subcommand; 2] = [
    Subcommand {
        name: "commit",
        short_for_the_flag: Some('n'),
        letters_taking_a_value: "mFCctU",
        letters_with_an_optional_value: "uS",
        long_flags_taking_the_next_word: &[
            "--message",
            "--file",
            "--author",
            "--date",
            "--template",
            "--reuse-message",
            "--reedit-message",
            "--fixup",
            "--squash",
            "--cleanup",
            "--trailer",
            "--pathspec-from-file",
            "--unified",
            "--inter-hunk-context",
        ],
    },
    Subcommand {
        name: "push",
        short_for_the_flag: None,
        letters_taking_a_value: "o",
        letters_with_an_optional_value: "",
        long_flags_taking_the_next_word: &["--push-option", "--repo", "--receive-pack", "--exec"],
    },
];

pub fn guard() -> Guard {
    Guard {
        name: String::from("no-verify"),
        stops: Pattern::Where(skips_the_hooks),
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

fn skips_the_hooks(asked: &Asked<'_>) -> bool {
    asked
        .ran()
        .iter()
        .any(|ran| ran.program == "git" && has_the_flag(&ran.args))
}

fn has_the_flag(git_arguments: &[String]) -> bool {
    let Some((name, args)) = subcommand(git_arguments) else {
        return false;
    };
    let Some(known) = RUN_HOOKS.iter().find(|one| one.name == name) else {
        return false;
    };
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        match known.reads(word) {
            Word::SkipsTheHooks => return true,
            Word::EndsTheFlags => return false,
            Word::TakesTheNext => {
                words.next();
            }
            Word::IsWhole => {}
        }
    }
    false
}

enum Word {
    SkipsTheHooks,
    EndsTheFlags,
    TakesTheNext,
    IsWhole,
}

impl Subcommand {
    fn reads(&self, word: &str) -> Word {
        if word == FLAG {
            return Word::SkipsTheHooks;
        }
        if word == ENDS_THE_FLAGS {
            return Word::EndsTheFlags;
        }
        if self.long_flags_taking_the_next_word.contains(&word) {
            return Word::TakesTheNext;
        }
        match word.strip_prefix('-') {
            Some(letters) if !letters.starts_with('-') => self.reads_letters(letters),
            _ => Word::IsWhole,
        }
    }

    fn reads_letters(&self, letters: &str) -> Word {
        for (at, letter) in letters.char_indices() {
            if Some(letter) == self.short_for_the_flag {
                return Word::SkipsTheHooks;
            }
            if self.letters_taking_a_value.contains(letter) {
                return if at + letter.len_utf8() == letters.len() {
                    Word::TakesTheNext
                } else {
                    Word::IsWhole
                };
            }
            if self.letters_with_an_optional_value.contains(letter) {
                return Word::IsWhole;
            }
        }
        Word::IsWhole
    }
}
