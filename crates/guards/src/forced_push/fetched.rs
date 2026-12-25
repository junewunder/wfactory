use super::clone::{BRANCHES, CloneHere, matched};
use crate::git_words::subcommand;

const TAKES_THE_NEXT: [&str; 11] = [
    "upload-pack",
    "shallow-since",
    "shallow-exclude",
    "refmap",
    "server-option",
    "negotiation-restrict",
    "negotiation-tip",
    "negotiation-include",
    "strategy-option",
    "filter",
    "cleanup",
];
const LETTERS_TAKING_THE_NEXT: [char; 3] = ['o', 's', 'X'];
const LETTERS_WITH_THEIR_VALUE: [char; 3] = ['j', 'r', 'S'];
const MULTIPLE_LETTER: char = 'm';
const FILLED_IN_WHEN_IT_RUNS: [char; 2] = ['$', '`'];
const FROM_PREFIXES: [&str; 3] = ["", "refs/", BRANCHES];

#[derive(Debug, PartialEq, Eq)]
pub struct Fetch {
    from: Remotes,
    refspecs: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Remotes {
    Any,
    Named(Vec<String>),
}

pub struct Renewed<'a> {
    pub remote: &'a str,
    pub full_name: &'a str,
    pub tracked_as: Option<&'a str>,
}

#[derive(Default)]
struct Words {
    all: bool,
    multiple: bool,
    more_refspecs_to_read: bool,
    operands: Vec<String>,
}

impl Fetch {
    pub fn of(git_arguments: &[String]) -> Option<Fetch> {
        let (name, args) = subcommand(git_arguments)?;
        let mut words = Words::of(args);
        match name {
            "fetch" | "pull" => {}
            "remote" if words.operands.first().is_some_and(|does| does == "update") => {
                words.operands.remove(0);
                words.multiple = true;
            }
            _ => return None,
        }
        if words.all || words.operands.is_empty() {
            return Some(Fetch {
                from: Remotes::Any,
                refspecs: Vec::new(),
            });
        }
        let mut refspecs = if words.multiple {
            Vec::new()
        } else {
            words.operands.split_off(1)
        };
        if words.more_refspecs_to_read {
            refspecs.clear();
        }
        refspecs.retain(|refspec| !refspec.starts_with('^'));
        Some(Fetch {
            from: Remotes::Named(words.operands),
            refspecs,
        })
    }

    pub fn renews(&self, lease: &Renewed<'_>, clone: &CloneHere<'_>) -> anyhow::Result<bool> {
        if self
            .refspecs
            .iter()
            .any(|refspec| writes(refspec, lease.tracked_as))
        {
            return Ok(true);
        }
        let brings_the_branch = self.refspecs.is_empty()
            || self
                .refspecs
                .iter()
                .any(|refspec| reads(refspec, lease.full_name));
        Ok(brings_the_branch && self.is_from(lease.remote, clone)?)
    }

    fn is_from(&self, remote: &str, clone: &CloneHere<'_>) -> anyhow::Result<bool> {
        let named = match &self.from {
            Remotes::Any => return Ok(true),
            Remotes::Named(named) => named,
        };
        if named
            .iter()
            .any(|name| name == remote || is_filled_in_when_it_runs(name))
        {
            return Ok(true);
        }
        let groups = clone.groups_with(remote)?;
        Ok(named
            .iter()
            .any(|name| groups.iter().any(|group| group.eq_ignore_ascii_case(name))))
    }
}

impl Words {
    fn of(args: &[String]) -> Words {
        let mut words = Words::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "--" {
                words.operands.extend(args.by_ref().cloned());
            } else if let Some(long) = arg.strip_prefix("--") {
                words.all |= "all".starts_with(long);
                words.multiple |= "multiple".starts_with(long);
                words.more_refspecs_to_read |= "stdin".starts_with(long);
                if TAKES_THE_NEXT.iter().any(|name| name.starts_with(long)) {
                    args.next();
                }
            } else if let Some(letters) = arg.strip_prefix('-') {
                if words.reads_letters(letters) {
                    args.next();
                }
            } else if arg.parse::<u32>().is_err() {
                words.operands.push(arg.clone());
            }
        }
        words
    }

    fn reads_letters(&mut self, letters: &str) -> bool {
        for (at, letter) in letters.char_indices() {
            if LETTERS_TAKING_THE_NEXT.contains(&letter) {
                return at + letter.len_utf8() == letters.len();
            }
            if LETTERS_WITH_THEIR_VALUE.contains(&letter) {
                return false;
            }
            self.multiple |= letter == MULTIPLE_LETTER;
        }
        false
    }
}

fn is_filled_in_when_it_runs(word: &str) -> bool {
    word.contains(FILLED_IN_WHEN_IT_RUNS)
}

fn reads(refspec: &str, full_name: &str) -> bool {
    let plain = refspec.strip_prefix('+').unwrap_or(refspec);
    let from = plain.split_once(':').map_or(plain, |(from, _)| from);
    is_filled_in_when_it_runs(refspec)
        || FROM_PREFIXES
            .iter()
            .any(|before| matched(&format!("{before}{from}"), full_name).is_some())
}

fn writes(refspec: &str, tracked_as: Option<&str>) -> bool {
    match (refspec.split_once(':'), tracked_as) {
        (Some((_, to)), Some(tracked_as)) => matched(to, tracked_as).is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Option<Fetch> {
        let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
        Fetch::of(&words)
    }

    fn from(remotes: &[&str], refspecs: &[&str]) -> Option<Fetch> {
        let owned = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect();
        Some(Fetch {
            from: Remotes::Named(owned(remotes)),
            refspecs: owned(refspecs),
        })
    }

    #[test]
    fn a_value_is_read_as_neither_a_remote_nor_a_refspec() {
        for line in [
            "fetch --depth 1 origin main",
            "fetch -j 4 --upload-pack a origin main",
            "fetch -qo a origin main",
            "pull -s ort -X ours origin main",
            "pull -rm --strategy ort -Sm origin main",
            "pull --rebase --autostash origin main",
        ] {
            assert_eq!(read(line), from(&["origin"], &["main"]), "{line}");
        }
    }

    #[test]
    fn every_operand_is_a_remote_where_git_takes_several() {
        for line in [
            "fetch --multiple a b",
            "fetch -qm a b",
            "fetch --mult a b",
            "remote -v update -p a b",
        ] {
            assert_eq!(read(line), from(&["a", "b"], &[]), "{line}");
        }
    }

    #[test]
    fn a_call_that_names_no_remote_may_fetch_from_any() {
        for line in ["fetch", "pull --rebase", "fetch --all", "remote update"] {
            assert_eq!(read(line).unwrap().from, Remotes::Any, "{line}");
        }
        for line in ["push origin", "remote", "remote prune origin"] {
            assert_eq!(read(line), None, "{line}");
        }
    }
}
