pub const PATHS_FROM_A_FILE: &str = "pathspec-from-file";
const PATHS_END_WITH_NUL: &str = "pathspec-file-nul";
const ENDS_THE_FLAGS: &str = "--";
const FILLED_IN_BY_THE_SHELL: [char; 2] = ['$', '`'];
const WITHOUT_A_VALUE: &[&str] = &[
    "all",
    "detach",
    "discard-changes",
    "force",
    "hard",
    "include-untracked",
    "keep-index",
    "merge",
    "staged",
    "worktree",
];

struct TakeAValue {
    letters: &'static [char],
    only_joined: &'static [char],
    long: &'static [&'static str],
}

fn those_of(command: &str) -> TakeAValue {
    let (letters, only_joined, long): (&[char], &[char], &[&str]) = match command {
        "checkout" => (
            &['b', 'B', 'U'],
            &['t'],
            &["orphan", "conflict", "unified", "inter-hunk-context"],
        ),
        "switch" => (
            &['c', 'C'],
            &['t'],
            &["create", "force-create", "orphan", "conflict"],
        ),
        "stash" => (
            &['m', 'U'],
            &[],
            &["message", "unified", "inter-hunk-context"],
        ),
        "clean" => (&['e'], &[], &["exclude"]),
        "restore" => (
            &['s', 'U'],
            &[],
            &["source", "conflict", "unified", "inter-hunk-context"],
        ),
        "reset" => (&['U'], &[], &["unified", "inter-hunk-context"]),
        _ => (&[], &[], &[]),
    };
    TakeAValue {
        letters,
        only_joined,
        long,
    }
}

impl TakeAValue {
    fn whole<'a>(&self, name: &'a str) -> (&'a str, bool) {
        if WITHOUT_A_VALUE.contains(&name) {
            return (name, false);
        }
        let with_a_value = self.long.iter().chain([&PATHS_FROM_A_FILE]);
        let without = [&PATHS_END_WITH_NUL].into_iter().chain(WITHOUT_A_VALUE);
        with_a_value
            .map(|long| (*long, true))
            .chain(without.map(|long| (*long, false)))
            .find(|(long, _)| !name.is_empty() && long.starts_with(name))
            .unwrap_or((name, false))
    }
}

pub fn is_filled_in(word: &str) -> bool {
    word.contains(FILLED_IN_BY_THE_SHELL)
}

pub struct Flags<'a> {
    names: Vec<&'a str>,
    before_the_value: &'a str,
    value: Option<&'a str>,
    is_joined: bool,
}

impl Flags<'_> {
    pub fn written(&self, value_for: impl Fn(&str, &str) -> String) -> Vec<String> {
        let before = self.before_the_value.to_owned();
        let Some((value, name)) = self.value.zip(self.names.last()) else {
            return vec![before];
        };
        let value = value_for(name, value);
        if self.is_joined {
            vec![before + &value]
        } else {
            vec![before, value]
        }
    }

    pub fn name_files(&self) -> bool {
        self.names
            .iter()
            .any(|name| [PATHS_FROM_A_FILE, PATHS_END_WITH_NUL].contains(name))
    }
}

pub struct Given<'a> {
    pub flags: Vec<Flags<'a>>,
    pub operands: Vec<&'a str>,
    pub after_the_dashes: Option<&'a [String]>,
}

impl<'a> Given<'a> {
    pub fn to(command: &str, args: &'a [String]) -> Given<'a> {
        let take_a_value = those_of(command);
        let mut given = Given {
            flags: Vec::new(),
            operands: Vec::new(),
            after_the_dashes: None,
        };
        let mut rest = args;
        while let Some((word, after)) = rest.split_first() {
            rest = after;
            if word == ENDS_THE_FLAGS {
                given.after_the_dashes = Some(after);
                break;
            }
            let (mut flags, wants_a_value) = if let Some(long) = word.strip_prefix("--") {
                read_long(word, long, &take_a_value)
            } else if let Some(letters) = word.strip_prefix('-').filter(|rest| !rest.is_empty()) {
                read_letters(word, letters, &take_a_value)
            } else {
                given.operands.push(word);
                continue;
            };
            if wants_a_value && let Some((value, after)) = after.split_first() {
                flags.value = Some(value);
                rest = after;
            }
            given.flags.push(flags);
        }
        given
    }

    pub fn has(&self, names: &[&str]) -> bool {
        self.flags
            .iter()
            .flat_map(|flags| &flags.names)
            .any(|name| names.contains(name))
    }

    pub fn value_of(&self, names: &[&str]) -> Option<&'a str> {
        self.flags
            .iter()
            .rfind(|flags| flags.names.last().is_some_and(|last| names.contains(last)))
            .and_then(|flags| flags.value)
    }

    pub fn paths(&self) -> Vec<String> {
        let after = self.after_the_dashes.unwrap_or_default();
        let before = self.operands.iter().map(|path| (*path).to_owned());
        before.chain(after.iter().cloned()).collect()
    }
}

fn read_long<'a>(word: &'a str, long: &'a str, take: &TakeAValue) -> (Flags<'a>, bool) {
    let (name, value) = match long.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (long, None),
    };
    let (name, takes_a_value) = take.whole(name);
    let flags = Flags {
        names: vec![name],
        before_the_value: &word[..word.len() - value.map_or(0, str::len)],
        value,
        is_joined: value.is_some(),
    };
    (flags, takes_a_value && value.is_none())
}

fn read_letters<'a>(word: &'a str, letters: &'a str, take: &TakeAValue) -> (Flags<'a>, bool) {
    let mut flags = Flags {
        names: Vec::new(),
        before_the_value: word,
        value: None,
        is_joined: false,
    };
    for (at, letter) in letters.char_indices() {
        let end = at + letter.len_utf8();
        flags.names.push(&letters[at..end]);
        let takes_the_next = take.letters.contains(&letter);
        if takes_the_next || take.only_joined.contains(&letter) {
            let joined = &letters[end..];
            if !joined.is_empty() {
                flags.before_the_value = &word[..word.len() - joined.len()];
                flags.value = Some(joined);
                flags.is_joined = true;
            }
            return (flags, takes_the_next && joined.is_empty());
        }
    }
    (flags, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_told_from_an_operand_however_the_flags_are_joined() {
        for (command, line, name, value, operands) in [
            ("checkout", "-qb new main", "b", Some("new"), &["main"][..]),
            ("checkout", "-bnew", "b", Some("new"), &[]),
            ("switch", "-cnew", "c", Some("new"), &[]),
            ("switch", "--force main", "force", None, &["main"]),
            (
                "switch",
                "--force-c new main",
                "force-create",
                Some("new"),
                &["main"],
            ),
            ("switch", "-qt origin/new", "t", None, &["origin/new"]),
            ("stash", "-um work a", "m", Some("work"), &["a"]),
            ("stash", "--mess=work a", "message", Some("work"), &["a"]),
            ("restore", "-SWs HEAD~1 .", "s", Some("HEAD~1"), &["."]),
            ("clean", "-fdekeep a", "e", Some("keep"), &["a"]),
            ("clean", "-fde keep a", "e", Some("keep"), &["a"]),
        ] {
            let args: Vec<String> = line.split(' ').map(str::to_owned).collect();
            let given = Given::to(command, &args);
            assert!(given.has(&[name]), "{line}");
            assert_eq!(given.value_of(&[name]), value, "{line}");
            assert_eq!(given.operands, operands, "{line}");
            let flags = given.flags.iter();
            let mut written: Vec<String> = flags
                .flat_map(|flags| flags.written(|_, value| value.to_owned()))
                .collect();
            written.extend(given.paths());
            assert_eq!(written, args, "{line}");
        }
    }
}
