use crate::git_words::subcommand;

const PUSH: &str = "push";
const TAKES_THE_NEXT_LETTER: char = 'o';
const TAKES_THE_NEXT: [&str; 5] = [
    "repo",
    "recurse-submodules",
    "receive-pack",
    "exec",
    "push-option",
];
const OTHERS: [&str; 18] = [
    "verbose",
    "quiet",
    "all",
    "branches",
    "tags",
    "porcelain",
    "force-if-includes",
    "thin",
    SET_UPSTREAM,
    "progress",
    "prune",
    "no-verify",
    "verify",
    "follow-tags",
    "signed",
    "atomic",
    "ipv4",
    "ipv6",
];
const FORCE: &str = "force";
const LEASE: &str = "force-with-lease";
const MIRROR: &str = "mirror";
const DELETE: &str = "delete";
const DRY_RUN: &str = "dry-run";
const SET_UPSTREAM: &str = "set-upstream";
const TURNS_OFF: &str = "no-";
const JUDGED_BY: [&str; 5] = [FORCE, LEASE, MIRROR, DELETE, DRY_RUN];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PushWords {
    pub forces: bool,
    pub leases: Vec<Option<String>>,
    pub mirrors: bool,
    pub is_a_dry_run: bool,
    pub sets_the_upstream: bool,
    deletes: bool,
    is_set_to_force: bool,
    refspecs: Vec<String>,
}

impl PushWords {
    pub fn of(git_arguments: &[String]) -> Option<PushWords> {
        let (name, args) = subcommand(git_arguments)?;
        if name != PUSH {
            return None;
        }
        let before = &git_arguments[..git_arguments.len() - args.len()];
        let mut words = PushWords {
            is_set_to_force: before.iter().any(|setting| forces_by_setting(setting)),
            ..PushWords::default()
        };
        let mut operands = Vec::new();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "--" {
                operands.extend(args.by_ref().cloned());
            } else if let Some(long) = arg.strip_prefix("--") {
                if words.reads_long(long) {
                    args.next();
                }
            } else if let Some(letters) = arg.strip_prefix('-') {
                if words.reads_letters(letters) {
                    args.next();
                }
            } else {
                operands.push(arg.clone());
            }
        }
        words.refspecs = operands.into_iter().skip(1).collect();
        words.forces |= words
            .refspecs
            .iter()
            .any(|refspec| refspec.starts_with('+'));
        Some(words)
    }

    fn reads_long(&mut self, long: &str) -> bool {
        let (name, value) = match long.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (long, None),
        };
        let (name, on) = match (known(name), name.strip_prefix(TURNS_OFF)) {
            (Some(name), _) => (name, true),
            (None, Some(turned_off)) => match known(turned_off) {
                Some(name) => (name, false),
                None => return false,
            },
            (None, None) => return false,
        };
        match name {
            FORCE => self.forces = on,
            LEASE if on => self.leases.push(value),
            LEASE => self.leases.clear(),
            MIRROR => self.mirrors = on,
            DELETE => self.deletes = on,
            DRY_RUN => self.is_a_dry_run = on,
            SET_UPSTREAM => self.sets_the_upstream = on,
            name => return on && value.is_none() && TAKES_THE_NEXT.contains(&name),
        }
        false
    }

    fn reads_letters(&mut self, letters: &str) -> bool {
        for (at, letter) in letters.char_indices() {
            match letter {
                'f' => self.forces = true,
                'd' => self.deletes = true,
                'n' => self.is_a_dry_run = true,
                'u' => self.sets_the_upstream = true,
                TAKES_THE_NEXT_LETTER => return at + letter.len_utf8() == letters.len(),
                _ => {}
            }
        }
        false
    }

    pub fn refspecs(&self) -> &[String] {
        &self.refspecs
    }

    pub fn may_overwrite_or_delete(&self) -> bool {
        !self.is_a_dry_run
            && (self.forces
                || self.mirrors
                || self.is_set_to_force
                || !self.leases.is_empty()
                || self.deleted().next().is_some())
    }

    pub fn deleted(&self) -> impl Iterator<Item = &str> {
        self.refspecs.iter().filter_map(|refspec| {
            let named = if self.deletes {
                Some(refspec.as_str())
            } else {
                refspec.strip_prefix(':')
            };
            named.filter(|named| !named.is_empty())
        })
    }

    pub fn expected_at(&self, full_name: &str) -> Option<&str> {
        self.leases
            .iter()
            .flatten()
            .filter_map(|lease| lease.split_once(':'))
            .filter(|(named, _)| {
                ["", "refs/", "refs/heads/", "refs/tags/"]
                    .iter()
                    .any(|before| full_name.strip_prefix(before) == Some(named))
            })
            .map(|(_, expected)| expected)
            .next_back()
    }
}

fn known(name: &str) -> Option<&'static str> {
    let mut every = JUDGED_BY.into_iter().chain(TAKES_THE_NEXT).chain(OTHERS);
    if let Some(whole) = every.clone().find(|known| *known == name) {
        return Some(whole);
    }
    let mut shortened = every.by_ref().filter(|known| known.starts_with(name));
    match (shortened.next(), shortened.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

fn forces_by_setting(setting: &str) -> bool {
    let (key, value) = setting.split_once('=').unwrap_or((setting, "true"));
    let key = key.to_ascii_lowercase();
    key.starts_with("remote.")
        && ((key.ends_with(".push") && value.starts_with('+')) || key.ends_with(".mirror"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> PushWords {
        let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
        PushWords::of(&words).unwrap()
    }

    #[test]
    fn a_shortened_or_turned_off_flag_is_read_as_git_reads_it() {
        assert!(read("push --force-w origin a").leases == [None]);
        assert!(read("push --mir origin").mirrors);
        assert!(read("push --dr -f origin a").is_a_dry_run);
        assert!(!read("push -f --no-force origin a").forces);
        assert!(
            read("push --force-with-lease --no-force-with-lease")
                .leases
                .is_empty()
        );
        assert_eq!(
            read("push --del origin a").deleted().collect::<Vec<_>>(),
            ["a"]
        );
    }

    #[test]
    fn a_value_is_not_read_as_a_flag_or_a_refspec() {
        for line in [
            "push -o -f origin a",
            "push -uo --force origin a",
            "push --push-option --mirror origin a",
            "push --repo +a origin",
            "push -- origin -f",
        ] {
            assert!(!read(line).may_overwrite_or_delete(), "{line}");
        }
    }

    #[test]
    fn a_lease_says_what_it_expects_of_the_ref_it_names() {
        let words = read("push --force-with-lease=a:1f --force-with-lease=refs/heads/b: origin");
        assert_eq!(words.expected_at("refs/heads/a"), Some("1f"));
        assert_eq!(words.expected_at("refs/heads/b"), Some(""));
        assert_eq!(words.expected_at("refs/heads/c"), None);
    }
}
