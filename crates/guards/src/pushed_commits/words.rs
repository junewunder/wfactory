use crate::git_words::subcommand;

const RESET_MODES: [&str; 5] = ["soft", "mixed", "hard", "merge", "keep"];
const GOES_ON_WITH_A_REBASE: [&str; 6] = [
    "continue",
    "skip",
    "abort",
    "quit",
    "edit-todo",
    "show-current-patch",
];
const COMMITS_NOTHING: [&str; 5] = ["dry-run", "short", "porcelain", "long", "help"];
const TURNS_OFF: &str = "no-";
const MEANS_NO: [&str; 5] = ["false", "no", "off", "0", ""];
const PULL_REBASE: &str = "pull.rebase=";
const MARKS_AN_EARLIER_COMMIT: [char; 3] = ['~', '^', '@'];

struct Grammar {
    takes_the_next: &'static [&'static str],
    letters_taking_the_next: &'static str,
    letters_with_their_value: &'static str,
}

const COMMIT: Grammar = Grammar {
    takes_the_next: &[
        "file",
        "author",
        "date",
        "message",
        "reedit-message",
        "reuse-message",
        "fixup",
        "squash",
        "trailer",
        "template",
        "cleanup",
        "unified",
        "inter-hunk-context",
        "pathspec-from-file",
    ],
    letters_taking_the_next: "FmcCtU",
    letters_with_their_value: "Su",
};
const REBASE: Grammar = Grammar {
    takes_the_next: &[
        "onto",
        "trailer",
        "whitespace",
        "empty",
        "exec",
        "strategy",
        "strategy-option",
    ],
    letters_taking_the_next: "CxsX",
    letters_with_their_value: "Sr",
};
const PULL: Grammar = Grammar {
    takes_the_next: &[
        "strategy",
        "strategy-option",
        "cleanup",
        "upload-pack",
        "depth",
        "deepen",
        "shallow-since",
        "shallow-exclude",
        "refmap",
        "server-option",
        "negotiation-tip",
        "filter",
    ],
    letters_taking_the_next: "osX",
    letters_with_their_value: "jrS",
};
const RESET: Grammar = Grammar {
    takes_the_next: &["unified", "inter-hunk-context", "pathspec-from-file"],
    letters_taking_the_next: "U",
    letters_with_their_value: "",
};

#[derive(Debug, PartialEq, Eq)]
pub enum Rewriting<'a> {
    Amend,
    Rebase(Rebase),
    Pull(Pull<'a>),
    Reset(Reset),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Rebase {
    pub onto: Option<String>,
    pub operands: Vec<String>,
    pub from_the_root: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Pull<'a> {
    pub before: &'a [String],
    pub operands: Vec<String>,
    pub rebases: Option<bool>,
    pub set_to_rebase: Option<bool>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Reset {
    pub mode: Option<&'static str>,
    pub to: String,
}

#[derive(Default)]
struct Words {
    flags: Vec<(String, Option<String>)>,
    operands: Vec<String>,
    after_the_dashes: Vec<String>,
}

impl Words {
    fn of(args: &[String], grammar: &Grammar) -> Words {
        let mut words = Words::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "--" {
                words.after_the_dashes.extend(args.by_ref().cloned());
            } else if let Some(long) = arg.strip_prefix("--") {
                let (name, mut value) = match long.split_once('=') {
                    Some((name, value)) => (name, Some(value.to_owned())),
                    None => (long, None),
                };
                let takes_one = grammar
                    .takes_the_next
                    .iter()
                    .any(|known| known.starts_with(name));
                if value.is_none() && takes_one {
                    value = args.next().cloned();
                }
                words.flags.push((name.to_owned(), value));
            } else if let Some(letters) = arg.strip_prefix('-').filter(|rest| !rest.is_empty()) {
                for (at, letter) in letters.char_indices() {
                    let rest = &letters[at + letter.len_utf8()..];
                    let takes_the_next = grammar.letters_taking_the_next.contains(letter);
                    let has_its_value =
                        takes_the_next || grammar.letters_with_their_value.contains(letter);
                    let value = match rest {
                        "" if takes_the_next => args.next().cloned(),
                        rest if has_its_value && !rest.is_empty() => Some(rest.to_owned()),
                        _ => None,
                    };
                    words.flags.push((letter.to_string(), value));
                    if has_its_value {
                        break;
                    }
                }
            } else {
                words.operands.push(arg.clone());
            }
        }
        words
    }

    fn has(&self, name: &str) -> bool {
        self.flags
            .iter()
            .rev()
            .find_map(|(given, _)| {
                if is_short_for(given, name) {
                    Some(true)
                } else {
                    let turned_off = given.strip_prefix(TURNS_OFF)?;
                    is_short_for(turned_off, name).then_some(false)
                }
            })
            .unwrap_or(false)
    }

    fn has_any(&self, names: &[&str]) -> bool {
        names.iter().any(|name| self.has(name))
    }

    fn rebases(&self) -> Option<bool> {
        if self.has("ff-only") {
            return Some(false);
        }
        self.flags.iter().rev().find_map(|(given, value)| {
            if given == "r" || is_short_for(given, "rebase") {
                Some(value.as_deref().is_none_or(asks_to_rebase))
            } else {
                let turned_off = given.strip_prefix(TURNS_OFF)?;
                is_short_for(turned_off, "rebase").then_some(false)
            }
        })
    }
}

fn is_short_for(given: &str, name: &str) -> bool {
    given.len() > 1 && name.starts_with(given)
}

pub fn asks_to_rebase(value: &str) -> bool {
    !MEANS_NO.contains(&value.to_ascii_lowercase().as_str())
}

impl Rewriting<'_> {
    pub fn of(git_arguments: &[String]) -> Option<Rewriting<'_>> {
        let (name, args) = subcommand(git_arguments)?;
        match name {
            "commit" => {
                let words = Words::of(args, &COMMIT);
                (words.has("amend") && !words.has_any(&COMMITS_NOTHING)).then_some(Rewriting::Amend)
            }
            "rebase" => {
                let words = Words::of(args, &REBASE);
                if words.has("help") || words.has_any(&GOES_ON_WITH_A_REBASE) {
                    return None;
                }
                let onto = words.flags.iter().rev().find(|(name, _)| name == "onto");
                Some(Rewriting::Rebase(Rebase {
                    onto: onto.and_then(|(_, value)| value.clone()),
                    from_the_root: words.has("root"),
                    operands: [words.operands, words.after_the_dashes].concat(),
                }))
            }
            "pull" => {
                let words = Words::of(args, &PULL);
                let rebases = words.rebases();
                if words.has_any(&["dry-run", "help"]) || rebases == Some(false) {
                    return None;
                }
                let before = &git_arguments[..git_arguments.len() - args.len() - 1];
                let set = before.iter().rev().find_map(|setting| {
                    let key = setting.get(..PULL_REBASE.len())?;
                    key.eq_ignore_ascii_case(PULL_REBASE)
                        .then(|| asks_to_rebase(&setting[PULL_REBASE.len()..]))
                });
                Some(Rewriting::Pull(Pull {
                    before,
                    rebases,
                    set_to_rebase: set,
                    operands: [words.operands, words.after_the_dashes].concat(),
                }))
            }
            "reset" => {
                let mut words = Words::of(args, &RESET);
                let takes_all_files = words.operands.len() == 1
                    && words.after_the_dashes.is_empty()
                    && !words.has_any(&["patch", "help"])
                    && !words.flags.iter().any(|(name, _)| name == "p");
                let to = words.operands.pop().filter(|_| takes_all_files)?;
                let mode = RESET_MODES.into_iter().find(|mode| words.has(mode));
                (to != "HEAD" && to != "@").then_some(Rewriting::Reset(Reset { mode, to }))
            }
            _ => None,
        }
    }

    pub fn is_told_by_its_words(&self) -> bool {
        match self {
            Rewriting::Amend | Rewriting::Rebase(_) => true,
            Rewriting::Pull(pull) => pull.rebases.or(pull.set_to_rebase) == Some(true),
            Rewriting::Reset(reset) => {
                reset.mode.is_some() || reset.to.contains(MARKS_AN_EARLIER_COMMIT)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn a_value_is_not_read_as_a_flag_or_an_operand() {
        for line in [
            "commit -am --amend",
            "commit -m x --author --amend",
            "commit --amend --no-amend",
            "reset --soft HEAD~1 -- a",
            "reset -- HEAD~1",
            "reset HEAD~1 a",
            "reset -p HEAD~1",
            "pull --rebase=false",
            "pull -r --no-rebase",
            "pull --rebase --ff-only",
            "rebase --abort",
            "rebase --cont",
        ] {
            assert_eq!(Rewriting::of(&words(line)), None, "{line}");
        }
        let line = words("rebase -x make --exec test -Xours --onto a -q b c");
        let Some(Rewriting::Rebase(rebase)) = Rewriting::of(&line) else {
            panic!("{line:?} is no rebase");
        };
        assert_eq!(rebase.onto.as_deref(), Some("a"));
        assert_eq!(rebase.operands, ["b", "c"]);
    }

    #[test]
    fn a_pull_says_whether_it_rebases_or_leaves_that_to_the_settings() {
        for (line, rebases, set) in [
            ("pull", None, None),
            ("pull -r origin main", Some(true), None),
            ("pull -qrmerges origin main", Some(true), None),
            ("pull --reb -s ort origin main", Some(true), None),
            ("-c Pull.Rebase=true pull", None, Some(true)),
            ("-c pull.rebase=false pull", None, Some(false)),
        ] {
            let line = words(line);
            let Some(Rewriting::Pull(pull)) = Rewriting::of(&line) else {
                panic!("{line:?} is no pull");
            };
            assert_eq!((pull.rebases, pull.set_to_rebase), (rebases, set));
            assert!(pull.operands.is_empty() || pull.operands == ["origin", "main"]);
        }
    }
}
