use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

use jiff::Timestamp;
use together::{Content, LookedAfter, Note, Whose};
use wf::first_look::WorkTree;

use crate::evidence::{Evidence, MayChange};
use crate::recap::How;

pub struct Change {
    pub file: PathBuf,
    pub at: Timestamp,
    pub how: How,
}

pub struct Changes {
    every: Vec<Change>,
    looks: HashMap<String, LookedAfter>,
}

pub struct Made {
    pub id: String,
    pub subject: String,
    pub surely: bool,
}

pub struct Commits {
    pub made: Vec<Made>,
    pub some_unread: bool,
}

pub fn without_dots(path: &Path) -> PathBuf {
    let mut found = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                found.pop();
            }
            other => found.push(other),
        }
    }
    found
}

pub fn settled(file: &Path) -> PathBuf {
    file.canonicalize()
        .ok()
        .or_else(|| {
            let folder = file.parent()?.canonicalize().ok()?;
            Some(folder.join(file.file_name()?))
        })
        .unwrap_or_else(|| without_dots(file))
}

impl Changes {
    pub fn of(evidence: &Evidence, note: Option<&Note>) -> Changes {
        let edited = evidence.edited.iter().map(|edited| Change {
            file: settled(&edited.file),
            at: edited.at,
            how: How::Changed,
        });
        let noted = note.into_iter().flat_map(|note| &note.changed);
        let noted = noted.map(|changed| Change {
            file: settled(&changed.file()),
            at: changed.at,
            how: match (&changed.whose, &changed.content) {
                (Whose::Its, Content::Deleted) => How::Deleted,
                (Whose::Its, _) => How::Changed,
                (Whose::PerhapsIts, _) => How::PerhapsChanged,
                (Whose::OneOf(_), _) => How::ChangedByItOrAnother,
            },
        });
        let mut every: Vec<Change> = edited.chain(noted).collect();
        every.sort_by_key(|change| change.at);
        Changes {
            every,
            looks: note
                .into_iter()
                .flat_map(|note| &note.looked_after)
                .map(|look| (look.call.clone(), look.clone()))
                .collect(),
        }
    }

    fn look_after(&self, call: &MayChange) -> Option<&Path> {
        let look = self.looks.get(call.call.as_ref()?)?;
        let was_over = look.had_ended || call.ended.is_some_and(|ended| ended <= look.at);
        was_over.then_some(look.work_tree.as_path())
    }

    pub fn all_were_seen_in(&self, work_tree: &Path, call: &MayChange) -> bool {
        self.look_after(call) == Some(work_tree)
    }

    pub fn some_may_be_unseen(&self, evidence: &Evidence, trees: &[WorkTree]) -> bool {
        evidence.may_change.iter().any(|call| {
            let Some(looked_at) = self.look_after(call) else {
                return true;
            };
            let known = trees.iter().map(WorkTree::folder);
            let looked = self.looks.values().map(|look| look.work_tree.as_path());
            known.chain(looked).any(|tree| tree != looked_at)
        })
    }

    pub fn files(&self) -> Vec<(&Path, How)> {
        let mut last: BTreeMap<&Path, &Change> = BTreeMap::new();
        for change in &self.every {
            let known = last.entry(&change.file).or_insert(change);
            if change.how.is_surely_its() || !known.how.is_surely_its() {
                *known = change;
            }
        }
        let mut last: Vec<&Change> = last.into_values().collect();
        last.sort_by_key(|change| std::cmp::Reverse(change.at));
        last.into_iter()
            .map(|change| (change.file.as_path(), change.how))
            .collect()
    }

    pub fn last_of(&self, file: &Path) -> Option<&Change> {
        self.every.iter().rfind(|change| change.file == file)
    }

    pub fn last_below(&self, folder: &Path) -> Option<Timestamp> {
        let below = |change: &&Change| change.file.starts_with(folder);
        self.every.iter().filter(below).map(|it| it.at).max()
    }

    pub fn count_between(&self, after: Timestamp, until: Option<Timestamp>) -> u64 {
        let files: std::collections::BTreeSet<&Path> = self
            .every
            .iter()
            .filter(|change| change.at > after && until.is_none_or(|until| change.at <= until))
            .map(|change| change.file.as_path())
            .collect();
        files.len() as u64
    }
}

pub fn trees(evidence: &Evidence, changes: &Changes) -> Vec<WorkTree> {
    let folders = evidence.folders.iter().map(PathBuf::as_path);
    let of_files = changes
        .every
        .iter()
        .filter_map(|change| change.file.parent());
    let mut trees: BTreeMap<PathBuf, WorkTree> = BTreeMap::new();
    for folder in folders.chain(of_files).filter(|folder| folder.is_dir()) {
        if let Some(tree) = WorkTree::around(folder) {
            trees.entry(tree.folder().to_path_buf()).or_insert(tree);
        }
    }
    trees.into_values().collect()
}

fn made_within(call: &MayChange, at: Timestamp) -> bool {
    at.as_second() >= call.began.as_second() && call.ended.is_none_or(|ended| at <= ended)
}

pub fn commits(evidence: &Evidence, trees: &[WorkTree]) -> Commits {
    let mut found = Vec::new();
    let mut some_unread = trees.is_empty() || evidence.folders.iter().any(|at| !at.is_dir());
    for tree in trees {
        let Ok(Some(commits)) = together::commits_made(tree) else {
            some_unread = true;
            continue;
        };
        for commit in commits {
            let mut calls = evidence
                .may_change
                .iter()
                .filter(|call| made_within(call, commit.at))
                .peekable();
            if calls.peek().is_none() {
                continue;
            }
            let surely = calls.any(|call| {
                let told = |word: &String| commit.id.starts_with(word.as_str());
                call.names_a_commit || call.commits_told.iter().any(told)
            });
            found.push((
                commit.at,
                Made {
                    id: commit.id,
                    subject: commit.subject,
                    surely,
                },
            ));
        }
    }
    found.sort_by_key(|(at, _)| *at);
    Commits {
        made: found.into_iter().map(|(_, made)| made).collect(),
        some_unread,
    }
}

pub fn uncommitted(trees: &[WorkTree]) -> Option<Vec<PathBuf>> {
    if trees.is_empty() {
        return None;
    }
    let mut files = Vec::new();
    for tree in trees {
        files.extend(together::uncommitted(tree).ok()?);
    }
    Some(files)
}
