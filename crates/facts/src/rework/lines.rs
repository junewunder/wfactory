use std::collections::{BTreeMap, HashMap};

use globset::GlobSet;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;

use super::patches::{File, Landed};

const FOLDERS_IN_A_PART: usize = 2;
const TOP_FOLDER: &str = "files in the top folder";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub added: u32,
    pub rewritten: u32,
}

pub struct Change {
    pub commit: String,
    pub at: Timestamp,
    pub title: String,
    pub parts: Vec<(String, Tally)>,
    pub rewritten_by: BTreeMap<usize, u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct AddedBy {
    change: usize,
    part: usize,
}

type LastAddedBy = Option<AddedBy>;

struct Gone<'a> {
    file: usize,
    text: &'a [u8],
    added_by: LastAddedBy,
}

struct Came<'a> {
    file: usize,
    text: &'a [u8],
    moved_from: Option<LastAddedBy>,
}

pub struct Replay<'r> {
    pub changes: Vec<Change>,
    files: HashMap<String, Vec<LastAddedBy>>,
    within: SignedDuration,
    left_out: &'r GlobSet,
}

impl Tally {
    pub fn plus(self, other: Tally) -> Tally {
        Tally {
            added: self.added + other.added,
            rewritten: self.rewritten + other.rewritten,
        }
    }

    pub fn share(self) -> Option<f64> {
        (self.added > 0).then(|| f64::from(self.rewritten) / f64::from(self.added))
    }
}

impl Change {
    pub fn tally(&self) -> Tally {
        self.parts
            .iter()
            .fold(Tally::default(), |sum, (_, tally)| sum.plus(*tally))
    }

    fn part_of(&mut self, path: &str) -> usize {
        let part = part(path);
        let known = self.parts.iter().position(|(name, _)| *name == part);
        known.unwrap_or_else(|| {
            self.parts.push((part, Tally::default()));
            self.parts.len() - 1
        })
    }
}

fn part(path: &str) -> String {
    let Some((folder, _)) = path.rsplit_once('/') else {
        return String::from(TOP_FOLDER);
    };
    let folders: Vec<&str> = folder.split('/').take(FOLDERS_IN_A_PART).collect();
    folders.join("/")
}

fn has_a_letter_or_digit(line: &[u8]) -> bool {
    line.iter()
        .any(|byte| byte.is_ascii_alphanumeric() || !byte.is_ascii())
}

fn match_moved<'a>(
    gone: &mut Vec<Gone<'a>>,
    came: &mut [Came<'a>],
    place: impl Fn(usize) -> Option<usize>,
) {
    let mut waiting: HashMap<(Option<usize>, &[u8]), Vec<usize>> = HashMap::new();
    for (nth, line) in came.iter().enumerate().rev() {
        if line.moved_from.is_none() {
            waiting
                .entry((place(line.file), line.text))
                .or_default()
                .push(nth);
        }
    }
    gone.retain(|line| {
        let found = waiting
            .get_mut(&(place(line.file), line.text))
            .and_then(Vec::pop);
        if let Some(nth) = found {
            came[nth].moved_from = Some(line.added_by);
        }
        found.is_none()
    });
}

fn put_into(known: &mut Vec<LastAddedBy>, file: &File<'_>, mut now: Vec<Vec<LastAddedBy>>) {
    for hunk in file.hunks.iter().rev() {
        if known.len() < hunk.at {
            known.resize(hunk.at, None);
        }
        let end = known.len().min(hunk.at + hunk.removed.len());
        known.splice(hunk.at..end, now.pop().unwrap_or_default());
    }
    while known.last() == Some(&None) {
        known.pop();
    }
}

impl<'r> Replay<'r> {
    pub fn new(within: SignedDuration, left_out: &'r GlobSet) -> Replay<'r> {
        Replay {
            changes: Vec::new(),
            files: HashMap::new(),
            within,
            left_out,
        }
    }

    pub fn land(&mut self, landed: Landed<'_>) {
        let (files, mut known) = self.take_known(landed.files);
        let mut gone = Vec::new();
        let mut came = Vec::new();
        for (nth, (file, known)) in files.iter().zip(&known).enumerate() {
            for hunk in &file.hunks {
                gone.extend(hunk.removed.iter().enumerate().map(|(line, text)| Gone {
                    file: nth,
                    text: text.trim_ascii(),
                    added_by: known.get(hunk.at + line).copied().flatten(),
                }));
                came.extend(hunk.added.iter().map(|text| Came {
                    file: nth,
                    text: text.trim_ascii(),
                    moved_from: None,
                }));
            }
        }
        gone.retain(|line| has_a_letter_or_digit(line.text));
        gone.sort_by_key(|line| line.added_by);
        match_moved(&mut gone, &mut came, Some);
        match_moved(&mut gone, &mut came, |_| None);

        let change = self.changes.len();
        self.charge(&gone, change, landed.at);
        let mut this = Change {
            commit: landed.commit,
            at: landed.at,
            title: landed.title,
            parts: Vec::new(),
            rewritten_by: BTreeMap::new(),
        };
        let mut came = came.into_iter().map(|line| match line.moved_from {
            Some(added_by) => added_by,
            None if has_a_letter_or_digit(line.text) => {
                let part = this.part_of(&files[line.file].path);
                this.parts[part].1.added += 1;
                Some(AddedBy { change, part })
            }
            None => None,
        });
        for (file, known) in files.iter().zip(&mut known) {
            let now = file
                .hunks
                .iter()
                .map(|hunk| came.by_ref().take(hunk.added.len()).collect())
                .collect();
            put_into(known, file, now);
        }
        drop(came);
        self.changes.push(this);
        for (file, known) in files.into_iter().zip(known) {
            if !file.is_gone && !file.is_binary && !known.is_empty() {
                self.files.insert(file.path, known);
            }
        }
    }

    fn take_known<'a>(&mut self, files: Vec<File<'a>>) -> (Vec<File<'a>>, Vec<Vec<LastAddedBy>>) {
        files
            .into_iter()
            .map(|file| {
                let known = self.files.remove(&file.was).unwrap_or_default();
                (file, known)
            })
            .filter(|(file, _)| !self.left_out.is_match(&file.path))
            .unzip()
    }

    fn charge(&mut self, gone: &[Gone<'_>], by: usize, at: Timestamp) {
        for AddedBy { change, part } in gone.iter().filter_map(|line| line.added_by) {
            let change = &mut self.changes[change];
            if at.duration_since(change.at) <= self.within {
                change.parts[part].1.rewritten += 1;
                *change.rewritten_by.entry(by).or_default() += 1;
            }
        }
    }

    pub fn forget_what_it_added(&mut self) {
        self.files.clear();
        self.changes.clear();
    }
}
