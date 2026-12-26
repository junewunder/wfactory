use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Text(u64);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Owned {
    by: AddedBy,
    text: Text,
}

type Known = Vec<Option<Owned>>;

struct Gone {
    file: usize,
    text: Text,
    added_by: LastAddedBy,
}

struct Stays {
    file: usize,
    text: Option<Text>,
    from: Option<LastAddedBy>,
}

struct Kept {
    line: usize,
    stays: Stays,
}

pub struct Replay<'r> {
    pub changes: Vec<Change>,
    files: HashMap<String, Known>,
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

impl Text {
    pub fn of(line: &[u8]) -> Option<Text> {
        let has_a_letter_or_digit = line
            .iter()
            .any(|byte| byte.is_ascii_alphanumeric() || !byte.is_ascii());
        has_a_letter_or_digit.then(|| {
            let mut hasher = DefaultHasher::new();
            line.trim_ascii().hash(&mut hasher);
            Text(hasher.finish())
        })
    }
}

fn kept_with_a_text_that_went(
    nth: usize,
    file: &File<'_>,
    known: &Known,
    went: &HashSet<Text>,
) -> Vec<Kept> {
    let mut hunks = file.hunks.iter().peekable();
    let mut kept = Vec::new();
    for (line, owned) in known.iter().enumerate() {
        while hunks
            .next_if(|hunk| hunk.at + hunk.removed.len() <= line)
            .is_some()
        {}
        if hunks.peek().is_some_and(|hunk| hunk.at <= line) {
            continue;
        }
        if let Some(owned) = owned.filter(|owned| went.contains(&owned.text)) {
            kept.push(Kept {
                line,
                stays: Stays {
                    file: nth,
                    text: Some(owned.text),
                    from: Some(Some(owned.by)),
                },
            });
        }
    }
    kept
}

fn let_the_older_stay(
    gone: &mut Vec<Gone>,
    stays: &mut [&mut Stays],
    place: impl Fn(usize) -> Option<usize>,
    git_may_have_picked_another: impl Fn(usize) -> bool,
) {
    gone.sort_by_key(|line| line.added_by);
    let mut waiting: HashMap<(Option<usize>, Text), Vec<usize>> = HashMap::new();
    let mut newest_last: HashMap<(Option<usize>, Text), Vec<usize>> = HashMap::new();
    for (nth, line) in stays.iter().enumerate().rev() {
        let Some(text) = line.text else { continue };
        let equal = (place(line.file), text);
        if line.from.is_none() {
            waiting.entry(equal).or_default().push(nth);
        } else if git_may_have_picked_another(line.file) {
            newest_last.entry(equal).or_default().push(nth);
        }
    }
    for equal in newest_last.values_mut() {
        equal.sort_by_key(|nth| stays[*nth].from);
    }
    gone.retain_mut(|line| {
        let equal = (place(line.file), line.text);
        if let Some(nth) = waiting.get_mut(&equal).and_then(Vec::pop) {
            stays[nth].from = Some(line.added_by);
            return false;
        }
        let change = |added_by: LastAddedBy| added_by.map(|by| by.change);
        let newer = newest_last.get_mut(&equal).and_then(|equal| {
            equal.pop_if(|nth| {
                stays[*nth]
                    .from
                    .is_some_and(|by| change(by) > change(line.added_by))
            })
        });
        if let Some(by) = newer.and_then(|nth| stays[nth].from.as_mut()) {
            std::mem::swap(by, &mut line.added_by);
        }
        true
    });
}

fn put_into(known: &mut Known, file: &File<'_>, mut now: Vec<Known>) {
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
                gone.extend(hunk.removed.iter().enumerate().filter_map(|(line, text)| {
                    let owned = known.get(hunk.at + line).copied().flatten();
                    Some(Gone {
                        file: nth,
                        text: Text::of(text)?,
                        added_by: owned.map(|owned| owned.by),
                    })
                }));
                came.extend(hunk.added.iter().map(|text| Stays {
                    file: nth,
                    text: Text::of(text),
                    from: None,
                }));
            }
        }
        let went: HashSet<Text> = gone.iter().map(|line| line.text).collect();
        let mut kept: Vec<Kept> = files
            .iter()
            .zip(&known)
            .enumerate()
            .flat_map(|(nth, (file, known))| kept_with_a_text_that_went(nth, file, known, &went))
            .collect();
        let mut stays: Vec<&mut Stays> = came
            .iter_mut()
            .chain(kept.iter_mut().map(|kept| &mut kept.stays))
            .collect();
        let is_renamed = |nth: usize| files[nth].was != files[nth].path;
        let_the_older_stay(&mut gone, &mut stays, Some, |_| true);
        let_the_older_stay(&mut gone, &mut stays, |_| None, is_renamed);
        for Kept { line, stays } in kept {
            known[stays.file][line] = stays
                .from
                .flatten()
                .zip(stays.text)
                .map(|(by, text)| Owned { by, text });
        }

        let change = self.changes.len();
        self.charge(&gone, change, landed.at);
        let mut this = Change {
            commit: landed.commit,
            at: landed.at,
            title: landed.title,
            parts: Vec::new(),
            rewritten_by: BTreeMap::new(),
        };
        let mut came = came.into_iter().map(|line| {
            let text = line.text?;
            let by = line.from.unwrap_or_else(|| {
                let part = this.part_of(&files[line.file].path);
                this.parts[part].1.added += 1;
                Some(AddedBy { change, part })
            })?;
            Some(Owned { by, text })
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

    fn take_known<'a>(&mut self, files: Vec<File<'a>>) -> (Vec<File<'a>>, Vec<Known>) {
        files
            .into_iter()
            .map(|file| {
                let known = self.files.remove(&file.was).unwrap_or_default();
                (file, known)
            })
            .filter(|(file, _)| !self.left_out.is_match(&file.path))
            .unzip()
    }

    fn charge(&mut self, gone: &[Gone], by: usize, at: Timestamp) {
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
