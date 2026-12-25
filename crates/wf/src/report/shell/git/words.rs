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
        self.without_text_it_only_handles()
            .into_iter()
            .filter_map(|word| {
                if word.starts_with('-') {
                    word.split_once('=').map(|(_, value)| value.to_owned())
                } else {
                    Some(word)
                }
            })
            .collect()
    }

    fn flags_before_text(&self) -> Option<(&'static [char], &'static str)> {
        if TAKES_A_MESSAGE.contains(&self.name) {
            Some((&['m'], "--message"))
        } else if SEARCHES_HISTORY.contains(&self.name) {
            Some((&['S', 'G'], "--grep"))
        } else {
            (self.name == GREP).then_some((&['e'], "-e"))
        }
    }

    pub fn without_text_it_only_handles(&self) -> Vec<String> {
        let Some((letters, long)) = self.flags_before_text() else {
            return self.before.iter().chain(self.args).cloned().collect();
        };
        let mut pattern_is_due = self.name == GREP
            && !self.args.iter().any(|arg| {
                short_flags(arg)
                    .is_some_and(|flags| flags.starts_with('e') || flags.ends_with(['e', 'f']))
            });
        let mut kept = self.before.to_vec();
        let mut previous = "";
        for arg in self.args {
            let flag = std::mem::replace(&mut previous, arg);
            let follows_its_flag = flag == long
                || short_flags(flag).is_some_and(|flags| {
                    flags.ends_with(letters) && (flags.len() == 1 || !flags.starts_with(letters))
                });
            if follows_its_flag {
                previous = "";
                continue;
            }
            let holds_text = short_flags(arg)
                .is_some_and(|flags| flags.len() > 1 && flags.starts_with(letters))
                || arg
                    .strip_prefix(long)
                    .is_some_and(|rest| rest.starts_with('='));
            let is_the_pattern =
                pattern_is_due && !arg.starts_with('-') && !GREP_FLAGS_WITH_A_VALUE.contains(&flag);
            if is_the_pattern {
                pattern_is_due = false;
            } else if !holds_text {
                kept.push(arg.clone());
            }
        }
        kept
    }
}

fn short_flags(arg: &str) -> Option<&str> {
    arg.strip_prefix('-')
        .filter(|flags| !flags.is_empty() && !flags.starts_with('-'))
}
