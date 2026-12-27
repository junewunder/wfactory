use std::path::{Path, PathBuf};

use crate::report::shell::{ENDS_THE_FLAGS, flags};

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
const GREP_PATTERN: TextFlag = TextFlag {
    letters: &['e'],
    long: "-e",
};
const TAKES_ONLY_FILES: [&str; 8] = [
    "add", "am", "apply", "clean", "mv", "restore", "rm", "stage",
];
const TAKES_REVISIONS_AND_FILES: &[&str] = &[
    "annotate",
    "blame",
    "checkout",
    "commit",
    "diff",
    "difftool",
    "log",
    "reset",
    "show",
    "stash",
    "update-index",
    "whatchanged",
];
const ONLY_SAYS_WHAT_IT_WOULD_DO: [&str; 2] = ["-n", "--dry-run"];
const LISTS_CHANGED_FILES: [&str; 7] = [
    "--name-only",
    "--name-status",
    "--stat",
    "--shortstat",
    "--numstat",
    "--dirstat",
    "--summary",
];
const SHOWS_THE_CHANGES_TOO: [&str; 3] = ["-p", "-u", "--patch"];
const FLAGS_BEFORE_NO_FILE: [(&str, &[&str]); 3] = [
    ("checkout", &["-b", "-B", "--orphan"]),
    ("clean", &["-e", "--exclude"]),
    ("restore", &["-s", "--source"]),
];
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
    pub fn folder_acted_in(&self, folder: &Path) -> PathBuf {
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

    pub(crate) fn folder_from(&self, folder: Option<&Path>) -> Option<PathBuf> {
        let mut folder = folder.map(Path::to_path_buf);
        let mut before = self.before.iter();
        while let Some(word) = before.next() {
            if word == "-C"
                && let Some(below) = before.next().map(Path::new)
            {
                folder = match folder {
                    Some(folder) => Some(folder.join(below)),
                    None => below.is_absolute().then(|| below.to_path_buf()),
                };
            }
        }
        folder
    }

    pub(crate) fn files_opened_or_changed(
        &self,
        is_there: impl Fn(&str) -> bool,
        is_folder: impl Fn(&str) -> bool,
        from_top: impl Fn(&str) -> String,
    ) -> Vec<String> {
        if self.searches_files() {
            return self.files_searched(is_there, from_top);
        }
        let takes_only_files = TAKES_ONLY_FILES.contains(&self.name);
        if !takes_only_files && !TAKES_REVISIONS_AND_FILES.contains(&self.name) {
            return Vec::new();
        }
        let Kept {
            may_be_flags,
            mut only_operands,
        } = self.kept_without_text();
        let mut words = &may_be_flags[self.before.len()..];
        if let Some(end) = words.iter().position(|word| word == ENDS_THE_FLAGS) {
            only_operands.extend_from_slice(&words[end + 1..]);
            words = &words[..end];
        }
        let has_any = |flags: &[&str]| {
            words
                .iter()
                .any(|word| flags.contains(&word.split('=').next().unwrap_or(word)))
        };
        let only_names_them = if takes_only_files {
            has_any(&ONLY_SAYS_WHAT_IT_WOULD_DO)
        } else {
            has_any(&LISTS_CHANGED_FILES) && !has_any(&SHOWS_THE_CHANGES_TOO)
        };
        let before_no_file = FLAGS_BEFORE_NO_FILE
            .iter()
            .find(|(name, _)| *name == self.name)
            .map_or(&[][..], |(_, flags)| flags);
        let mut previous = "";
        let mut files = Vec::new();
        for word in words {
            let follows = std::mem::replace(&mut previous, word);
            if word.starts_with('-') || before_no_file.contains(&follows) {
                continue;
            }
            if self.name == "show"
                && let Some((revision, path)) = word.split_once(':')
                && !revision.is_empty()
                && !path.is_empty()
                && !path.starts_with('/')
            {
                if path.ends_with('/') {
                    continue;
                }
                let path = if path.starts_with("./") || path.starts_with("../") {
                    path.to_owned()
                } else {
                    from_top(path)
                };
                if !is_folder(&path) {
                    files.push(path);
                }
            } else if !only_names_them && (takes_only_files || is_there(word)) {
                files.push(word.clone());
            }
        }
        if !only_names_them {
            files.extend(only_operands);
        }
        files.retain(|file| !file.starts_with(':'));
        files
    }

    fn files_searched(
        &self,
        is_there: impl Fn(&str) -> bool,
        from_top: impl Fn(&str) -> String,
    ) -> Vec<String> {
        let (before, after) = GREP_PATTERN.split_where_flags_end(self.args);
        let words: Vec<&str> = before.iter().map(String::as_str).collect();
        let options = flags(
            "ABCefm",
            &[
                "after-context",
                "before-context",
                "context",
                "max-count",
                "max-depth",
                "threads",
            ],
        );
        let (given, operands) = options.read_among_operands(&words);
        if given.has(&["help"]) {
            return Vec::new();
        }
        let mut candidates = operands.into_iter();
        let mut paths = after.iter().map(String::as_str);
        if given.value(&["e", "f"]).is_none()
            && candidates.next().is_none()
            && paths.next().is_none()
        {
            return Vec::new();
        }
        let mut files: Vec<String> = candidates
            .filter(|word| word.starts_with(':') || is_there(word))
            .chain(paths.filter(|word| *word != ENDS_THE_FLAGS))
            .filter_map(|word| grep_path(word, &from_top))
            .collect();
        if files.is_empty() {
            files.push(".".to_owned());
        }
        files.extend(
            given
                .values(&["f"])
                .filter(|word| *word != "-")
                .map(str::to_owned),
        );
        files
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
            return Some(GREP_PATTERN);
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

fn grep_path(word: &str, from_top: &impl Fn(&str) -> String) -> Option<String> {
    let Some(spec) = word.strip_prefix(':') else {
        return Some(word.to_owned());
    };
    let (top, path) = if let Some(long) = spec.strip_prefix('(') {
        let (magic, path) = long.split_once(')')?;
        let has = |name: &str| magic.split(',').any(|part| part == name);
        if has("exclude") {
            return None;
        }
        (has("top"), path)
    } else {
        let path = spec.trim_start_matches('/');
        if path.starts_with(['!', '^']) {
            return None;
        }
        (
            spec.starts_with('/'),
            path.strip_prefix(':').unwrap_or(path),
        )
    };
    Some(if top { from_top(path) } else { path.to_owned() })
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
            let found = GitWords::of(&words).folder_acted_in(Path::new("/a"));
            assert_eq!(found, Path::new(there), "{line}");
        }
    }
}
