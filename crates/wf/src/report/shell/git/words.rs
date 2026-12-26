use std::path::{Path, PathBuf};

use crate::report::shell::ENDS_THE_FLAGS;

const FLAGS_WITH_A_VALUE: [&str; 6] = [
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
];
const TAKES_A_MESSAGE: [&str; 5] = ["commit", "tag", "notes", "stash", "merge"];
const SEARCHES_HISTORY: [&str; 7] = [
    "log",
    "show",
    "diff",
    "shortlog",
    "rev-list",
    "reflog",
    "whatchanged",
];
const GREP: &str = "grep";
const GREP_FLAGS_WITH_A_VALUE: [&str; 7] = [
    "-A",
    "-B",
    "-C",
    "-m",
    "--max-count",
    "--max-depth",
    "--threads",
];

#[derive(Debug, Clone, Copy)]
pub struct GitWords<'a> {
    pub before: &'a [String],
    pub name: &'a str,
    pub args: &'a [String],
}

impl GitWords<'_> {
    pub fn folder_from(&self, folder: &Path) -> PathBuf {
        let mut there = folder.to_path_buf();
        let mut named = None;
        let mut words = self.before.iter();
        while let Some(word) = words.next() {
            let (flag, joined) = match word.split_once('=') {
                Some((flag, value)) => (flag, Some(value)),
                None => (word.as_str(), None),
            };
            if !FLAGS_WITH_A_VALUE.contains(&flag) {
                continue;
            }
            let Some(value) = joined.or_else(|| words.next().map(String::as_str)) else {
                continue;
            };
            match flag {
                "-C" => there.push(value),
                "--work-tree" => named = Some(value),
                "--git-dir" if named.is_none() => named = Some(value),
                _ => {}
            }
        }
        named.map_or(there.clone(), |named| there.join(named))
    }

    pub fn of(words: &[String]) -> GitWords<'_> {
        let mut at = 0;
        while let Some(word) = words.get(at).filter(|word| word.starts_with('-')) {
            at += if FLAGS_WITH_A_VALUE.contains(&word.as_str()) {
                2
            } else {
                1
            };
        }
        let at = at.min(words.len());
        GitWords {
            before: &words[..at],
            name: words.get(at).map_or("", String::as_str),
            args: words.get(at + 1..).unwrap_or_default(),
        }
    }

    pub fn searches_files(&self) -> bool {
        self.name == GREP
    }

    pub fn paths_named(&self) -> Vec<String> {
        let Kept {
            may_be_flags,
            only_operands,
        } = self.kept_without_text();
        may_be_flags
            .into_iter()
            .filter_map(|word| {
                if word.starts_with('-') {
                    word.split_once('=').map(|(_, value)| value.to_owned())
                } else {
                    Some(word)
                }
            })
            .chain(only_operands)
            .collect()
    }

    fn flag_before_text(&self) -> Option<TextFlag> {
        let (letters, long): (&[char], &str) = if TAKES_A_MESSAGE.contains(&self.name) {
            (&['m'], "--message")
        } else if SEARCHES_HISTORY.contains(&self.name) {
            (&['S', 'G'], "--grep")
        } else if self.name == GREP {
            (&['e'], "-e")
        } else {
            return None;
        };
        Some(TextFlag { letters, long })
    }

    pub fn without_text_it_only_handles(&self) -> Vec<String> {
        let Kept {
            mut may_be_flags,
            only_operands,
        } = self.kept_without_text();
        may_be_flags.extend(only_operands);
        may_be_flags
    }

    fn kept_without_text(&self) -> Kept {
        let Some(text_flag) = self.flag_before_text() else {
            return Kept {
                may_be_flags: self.before.iter().chain(self.args).cloned().collect(),
                only_operands: Vec::new(),
            };
        };
        let (args, after_the_flags) = text_flag.split_where_flags_end(self.args);
        let mut pattern_is_due = self.name == GREP
            && !args.iter().any(|arg| {
                short_flags(arg)
                    .is_some_and(|flags| flags.starts_with('e') || flags.ends_with(['e', 'f']))
            });
        let mut may_be_flags = self.before.to_vec();
        let mut previous = "";
        for arg in args {
            let flag = std::mem::replace(&mut previous, arg);
            if text_flag.takes_the_next(flag) {
                previous = "";
                continue;
            }
            let is_the_pattern =
                pattern_is_due && !arg.starts_with('-') && !GREP_FLAGS_WITH_A_VALUE.contains(&flag);
            if is_the_pattern {
                pattern_is_due = false;
            } else if !text_flag.is_joined_to_its_text(arg) {
                may_be_flags.push(arg.clone());
            }
        }
        let mut only_operands = after_the_flags.to_vec();
        if pattern_is_due && !only_operands.is_empty() {
            only_operands.remove(0);
            if let Some(paths_follow) = only_operands.iter().position(|arg| arg == ENDS_THE_FLAGS) {
                only_operands.remove(paths_follow);
            }
        }
        Kept {
            may_be_flags,
            only_operands,
        }
    }
}

struct Kept {
    may_be_flags: Vec<String>,
    only_operands: Vec<String>,
}

struct TextFlag {
    letters: &'static [char],
    long: &'static str,
}

impl TextFlag {
    fn takes_the_next(&self, flag: &str) -> bool {
        flag == self.long
            || short_flags(flag).is_some_and(|flags| {
                flags.ends_with(self.letters)
                    && (flags.len() == 1 || !flags.starts_with(self.letters))
            })
    }

    fn is_joined_to_its_text(&self, arg: &str) -> bool {
        short_flags(arg).is_some_and(|flags| flags.len() > 1 && flags.starts_with(self.letters))
            || arg
                .strip_prefix(self.long)
                .is_some_and(|rest| rest.starts_with('='))
    }

    fn split_where_flags_end<'a>(&self, args: &'a [String]) -> (&'a [String], &'a [String]) {
        let mut is_text = false;
        let end = args.iter().position(|arg| {
            if is_text {
                is_text = false;
                return false;
            }
            is_text = self.takes_the_next(arg);
            arg == ENDS_THE_FLAGS
        });
        end.map_or((args, &[]), |end| (&args[..end], &args[end + 1..]))
    }
}

fn short_flags(arg: &str) -> Option<&str> {
    arg.strip_prefix('-')
        .filter(|flags| !flags.is_empty() && !flags.starts_with('-'))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::GitWords;

    #[test]
    fn the_folder_git_acts_from_is_the_one_its_flags_name() {
        for (line, there) in [
            ("commit -C HEAD", "/a"),
            ("-c x=y -C b -C c commit", "/a/b/c"),
            ("--git-dir=b/.git --work-tree b push", "/a/b"),
            ("-C /b --git-dir .git push", "/b/.git"),
        ] {
            let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
            let found = GitWords::of(&words).folder_from(Path::new("/a"));
            assert_eq!(found, Path::new(there), "{line}");
        }
    }
}
