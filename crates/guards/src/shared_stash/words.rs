use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::report::shell::Ran;

use crate::git::Git;
use crate::git_words::subcommand;
use crate::patterns::without_dots;

const ENDS_THE_FLAGS: &str = "--";
const CHANGES_THE_FOLDER: &str = "-C";
const LETTERS_WITH_A_VALUE: [(&str, &str); 6] = [
    ("checkout", "bBU"),
    ("clean", "e"),
    ("commit", "mFCctU"),
    ("restore", "sU"),
    ("stash", "mU"),
    ("switch", "cC"),
];
const LONG_WITH_A_VALUE: [&str; 17] = [
    "author",
    "cleanup",
    "conflict",
    "create",
    "date",
    "exclude",
    "file",
    "fixup",
    "force-create",
    "message",
    "orphan",
    "reedit-message",
    "reuse-message",
    "source",
    "squash",
    "template",
    "trailer",
];
const ALL_PATHS: [&str; 2] = [":/", ":/."];
const HERE: [&str; 2] = [".", "./"];
const HEAD: &str = "HEAD";
const SAVES: &str = "save";
const PUTS: [&str; 2] = ["push", SAVES];
const THE_ONE_BEFORE: (&str, &str) = ("-", "@{-1}");
const SEARCHES_OR_IS_A_PATH: char = ':';

pub struct Words<'a> {
    pub name: &'a str,
    letters: Vec<char>,
    long: Vec<&'a str>,
    source: Option<&'a str>,
    operands: Vec<&'a str>,
    before_the_dashes: Option<usize>,
    folder: PathBuf,
    top: PathBuf,
}

pub struct Names {
    pub all: bool,
    pub files: BTreeSet<PathBuf>,
}

pub struct NamedPaths<'a> {
    pub tree: Option<&'a str>,
    pub tree_differs_from_head: bool,
    pub has_paths: bool,
    pub names: Names,
}

impl<'a> Words<'a> {
    pub fn of(ran: &'a Ran, folder: &Path, top: &Path) -> Option<Words<'a>> {
        let (name, mut args) = subcommand(&ran.args)?;
        let mut only_names_its_entry = false;
        if name == "stash"
            && let Some((verb, rest)) = args.split_first()
            && PUTS.contains(&verb.as_str())
        {
            args = rest;
            only_names_its_entry = verb == SAVES;
        }
        let before_the_name = ran.args.iter().take_while(|word| *word != name);
        let mut at = folder.to_path_buf();
        let mut is_a_folder = false;
        for word in before_the_name {
            if is_a_folder {
                at.push(word);
            }
            is_a_folder = word == CHANGES_THE_FOLDER;
        }
        let mut words = Words {
            name,
            letters: Vec::new(),
            long: Vec::new(),
            source: None,
            operands: Vec::new(),
            before_the_dashes: None,
            folder: at.canonicalize().unwrap_or(at),
            top: top.canonicalize().unwrap_or_else(|_| top.to_owned()),
        };
        words.read(args);
        if only_names_its_entry {
            words.operands.clear();
        }
        Some(words)
    }

    fn read(&mut self, args: &'a [String]) {
        let with_a_value = LETTERS_WITH_A_VALUE
            .iter()
            .find(|(name, _)| *name == self.name)
            .map_or("", |(_, letters)| letters);
        let mut args = args.iter().map(String::as_str);
        while let Some(word) = args.next() {
            if word == ENDS_THE_FLAGS {
                self.before_the_dashes = Some(self.operands.len());
                self.operands.extend(args);
                return;
            }
            if let Some(long) = word.strip_prefix(ENDS_THE_FLAGS) {
                let (long, attached) = match long.split_once('=') {
                    Some((long, value)) => (long, Some(value)),
                    None => (long, None),
                };
                self.long.push(long);
                if LONG_WITH_A_VALUE.contains(&long) {
                    let value = attached.or_else(|| args.next());
                    if long == "source" {
                        self.source = value;
                    }
                }
            } else if let Some(letters) = word.strip_prefix('-').filter(|rest| !rest.is_empty()) {
                for (at, letter) in letters.char_indices() {
                    self.letters.push(letter);
                    if with_a_value.contains(letter) {
                        let attached = &letters[at + letter.len_utf8()..];
                        let value = Some(attached)
                            .filter(|value| !value.is_empty())
                            .or_else(|| args.next());
                        if letter == 's' {
                            self.source = value;
                        }
                        break;
                    }
                }
            } else {
                self.operands.push(word);
            }
        }
    }

    pub fn has(&self, letter: char, long: &str) -> bool {
        self.has_letter(letter) || self.has_long(long)
    }

    fn has_letter(&self, letter: char) -> bool {
        self.letters.contains(&letter)
    }

    pub fn has_long(&self, long: &str) -> bool {
        self.long.contains(&long)
    }

    pub fn takes_untracked(&self) -> bool {
        self.has('u', "include-untracked") || self.has('a', "all")
    }

    pub fn names(&self) -> Names {
        self.names_from(&self.operands)
    }

    fn names_from(&self, paths: &[&str]) -> Names {
        let whole_tree = paths.is_empty()
            || paths.iter().any(|path| {
                ALL_PATHS.contains(path) || (self.folder == self.top && HERE.contains(path))
            });
        let all = match self.name {
            "commit" => paths.is_empty(),
            "clean" => self.has_letter('d') && whole_tree,
            _ => whole_tree,
        };
        let files = paths
            .iter()
            .filter(|path| !path.starts_with(SEARCHES_OR_IS_A_PATH))
            .map(|path| without_dots(&self.folder.join(path)))
            .filter_map(|file| file.strip_prefix(&self.top).ok().map(Path::to_owned))
            .collect();
        Names { all, files }
    }

    pub fn paths_after_a_tree(&self) -> NamedPaths<'a> {
        let top = &self.top;
        let (tree, paths) = if self.name == "restore" {
            (self.source, self.operands.as_slice())
        } else {
            match (self.operands.split_first(), self.before_the_dashes) {
                (Some((first, rest)), Some(1)) => (Some(*first), rest),
                (Some((first, rest)), None) if tree_of(first, top).is_some() => {
                    (Some(*first), rest)
                }
                _ => (None, self.operands.as_slice()),
            }
        };
        let tree_differs_from_head = match tree {
            Some(tree) => tree_of(tree, top) != tree_of(HEAD, top),
            None => false,
        };
        NamedPaths {
            tree,
            tree_differs_from_head,
            has_paths: !paths.is_empty(),
            names: self.names_from(paths),
        }
    }
}

fn tree_of(named: &str, top: &Path) -> Option<Vec<u8>> {
    if named.starts_with(SEARCHES_OR_IS_A_PATH) {
        return None;
    }
    let (short, whole) = THE_ONE_BEFORE;
    let named = if named == short { whole } else { named };
    let tree = format!("{named}^{{tree}}");
    Git::new(top, &["rev-parse", "--verify", "--quiet", &tree])
        .bytes_or_none_at_exit_1()
        .unwrap_or_default()
}
