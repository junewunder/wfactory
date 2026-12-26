use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use wf::first_look::WorkTree;
use wf::report::shell::everything_ran_in_the_past_with_folders_as_named;

use crate::evidence::{Evidence, Used};
use crate::work::settled;

const NEVER_KEPT: [&str; 3] = ["/dev", "/proc", "/sys"];
const OF_THE_SYSTEM: [&str; 10] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/nix", "/opt", "/System", "/Library",
];
const TOOLS_AT_HOME: [&str; 7] = [
    ".cargo", ".rustup", ".cache", ".npm", ".nvm", ".pyenv", ".local",
];
const BETWEEN_WORDS: &str = "\"'`()[]{}<>=;,|&";
const ENDS_A_SENTENCE: [char; 5] = ['.', ':', ';', '!', '?'];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    Changed,
    NamedByAPerson,
    InACommand,
    Read,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outside {
    pub file: PathBuf,
    pub why: Why,
    pub is_gone: bool,
}

pub struct Around<'a> {
    pub trees: &'a [WorkTree],
    pub told_as_folders: &'a [PathBuf],
    pub of_the_harness: Vec<PathBuf>,
    pub home: Option<PathBuf>,
}

impl fmt::Display for Outside {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = match self.why {
            Why::Changed => "changed by the session",
            Why::NamedByAPerson => "named by the person",
            Why::InACommand => "used in a command",
            Why::Read => "read by the session",
        };
        let gone = if self.is_gone { ", already gone" } else { "" };
        write!(f, "{} ({why}{gone})", self.file.display())
    }
}

impl Around<'_> {
    fn placed(&self, word: &str, folder: &Path) -> PathBuf {
        match (word.strip_prefix("~/"), &self.home) {
            (Some(below), Some(home)) => home.join(below),
            _ => folder.join(word),
        }
    }

    fn is_inside(&self, file: &Path) -> bool {
        let is_known = |tree: WorkTree| {
            let mut trees = self.trees.iter();
            trees.any(|known| known.repository == tree.repository)
        };
        self.told_as_folders
            .iter()
            .any(|folder| file.starts_with(folder))
            || file
                .parent()
                .and_then(WorkTree::around)
                .is_some_and(is_known)
    }

    fn is_of_a_tool(&self, file: &Path) -> bool {
        let at_home = self.home.iter();
        let mut tools = at_home.flat_map(|home| TOOLS_AT_HOME.map(|tool| home.join(tool)));
        OF_THE_SYSTEM.iter().any(|system| file.starts_with(system))
            || self.of_the_harness.iter().any(|own| file.starts_with(own))
            || tools.any(|tool| file.starts_with(tool))
    }

    fn is_told(&self, file: &Path, why: Why) -> bool {
        !NEVER_KEPT.iter().any(|system| file.starts_with(system))
            && !(why > Why::NamedByAPerson && self.is_of_a_tool(file))
            && !self.is_inside(file)
    }
}

fn paths_written_out(text: &str) -> impl Iterator<Item = &str> {
    text.split(|letter: char| letter.is_whitespace() || BETWEEN_WORDS.contains(letter))
        .map(|word| {
            word.trim_start_matches('@')
                .trim_end_matches(ENDS_A_SENTENCE)
        })
        .filter(|word| word.starts_with('/') || word.starts_with("~/") || word.starts_with("../"))
}

fn named_in_a_command(command: &str, folder: &Path, around: &Around<'_>) -> BTreeSet<PathBuf> {
    let mut named: BTreeSet<PathBuf> = paths_written_out(command)
        .map(|word| around.placed(word, folder))
        .collect();
    for ran in everything_ran_in_the_past_with_folders_as_named(command, folder) {
        let Some(folder) = &ran.folder else {
            continue;
        };
        let its_own_path = Some(&ran.program_as_typed).filter(|program| program.contains('/'));
        let words = its_own_path.into_iter().chain(&ran.ran.args);
        named.extend(words.map(|word| around.placed(word, folder)));
    }
    named
}

pub fn files_outside(evidence: &Evidence, around: &Around<'_>) -> Vec<Outside> {
    let mut found: BTreeMap<PathBuf, (Why, Timestamp)> = BTreeMap::new();
    let mut add = |file: &Path, why: Why, at: Timestamp| {
        let known = found.entry(settled(file)).or_insert((why, at));
        *known = (known.0.min(why), known.1.max(at));
    };
    for edited in &evidence.edited {
        add(&edited.file, Why::Changed, edited.at);
    }
    let first_folder = evidence
        .folders
        .first()
        .map_or(Path::new("/"), PathBuf::as_path);
    for typed in &evidence.typed {
        for word in paths_written_out(&typed.text) {
            let file = around.placed(word, first_folder);
            if file.is_file() {
                add(&file, Why::NamedByAPerson, typed.at);
            }
        }
    }
    for used in &evidence.used {
        match used {
            Used::Read { at, file } if file.is_file() => add(file, Why::Read, *at),
            Used::Read { .. } => {}
            Used::ByACommand {
                at,
                command,
                folder,
                ..
            } => {
                for file in named_in_a_command(command, folder, around) {
                    if file.is_file() {
                        add(&file, Why::InACommand, *at);
                    }
                }
            }
        }
    }
    let mut outside: Vec<(Outside, Timestamp)> = found
        .into_iter()
        .filter(|(file, (why, _))| around.is_told(file, *why))
        .map(|(file, (why, at))| {
            let is_gone = !file.exists();
            (Outside { file, why, is_gone }, at)
        })
        .collect();
    outside.sort_by_key(|(it, at)| (it.why, it.is_gone, std::cmp::Reverse(*at)));
    outside.into_iter().map(|(it, _)| it).collect()
}
