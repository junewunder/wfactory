use super::words::GitWords;
use crate::report::shell::ENDS_THE_FLAGS;

const FLAG: &str = "--no-verify";
const SETTING: &str = "core.hookspath";
const SETS_FOR_ONE_COMMAND: &str = "-c";
const SETS_FROM_A_VARIABLE: &str = "--config-env";
const CONFIG: &str = "config";
const CONFIG_WRITES: [&str; 6] = [
    "set",
    "unset",
    "--add",
    "--replace-all",
    "--unset",
    "--unset-all",
];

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

pub fn skips_the_hooks(subcommand: &str, args: &[String]) -> bool {
    let Some(known) = RUN_HOOKS.iter().find(|one| one.name == subcommand) else {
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

fn names_it(word: &str) -> bool {
    word.split('=')
        .next()
        .is_some_and(|key| key.eq_ignore_ascii_case(SETTING))
}

pub fn sets_the_hooks_path_for_one_command(before_the_subcommand: &[String]) -> bool {
    let joined = before_the_subcommand.iter().any(|word| {
        word.strip_prefix(SETS_FROM_A_VARIABLE)
            .and_then(|rest| rest.strip_prefix('='))
            .is_some_and(names_it)
    });
    joined
        || before_the_subcommand.windows(2).any(|pair| {
            [SETS_FOR_ONE_COMMAND, SETS_FROM_A_VARIABLE].contains(&pair[0].as_str())
                && names_it(&pair[1])
        })
}

pub fn configures_the_hooks_path(words: &GitWords<'_>) -> bool {
    if words.name != CONFIG {
        return false;
    }
    let Some(at) = words.args.iter().position(|word| names_it(word)) else {
        return false;
    };
    let (before, after) = (&words.args[..at], &words.args[at + 1..]);
    let reads = before
        .iter()
        .any(|word| word == "get" || word.starts_with("--get"));
    let writes = before
        .iter()
        .any(|word| CONFIG_WRITES.contains(&word.as_str()));
    writes || !reads && after.iter().any(|word| !word.starts_with('-'))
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
