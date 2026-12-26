use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use wf::first_look::WorkTree;

use crate::git::{Commit, commits_made, files_committed_in};
use crate::kept::Folder;
use crate::look::Looker;
use crate::note::{Changed, Content, Note, Notes, Session, Whose};
use crate::on_disk::content_of;

pub struct Others {
    tree: WorkTree,
    sessions: BTreeSet<Session>,
    notes: Vec<Note>,
    own: Option<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    pub session: Session,
    pub files: Vec<PathBuf>,
    pub surely: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worked {
    pub session: Session,
    pub files: Vec<PathBuf>,
    pub commits: usize,
    pub surely: bool,
}

struct SinceCommitted {
    commits: Vec<Commit>,
    files_of_the_last: BTreeMap<usize, BTreeSet<PathBuf>>,
}

impl SinceCommitted {
    fn holds(&mut self, tree: &WorkTree, change: &Changed) -> anyhow::Result<bool> {
        let since: Vec<Commit> = self
            .commits
            .iter()
            .filter(|commit| commit.at.as_second() > change.at.as_second())
            .cloned()
            .collect();
        if let Some(files) = self.files_of_the_last.get(&since.len()) {
            return Ok(files.contains(&change.path));
        }
        let files: BTreeSet<PathBuf> = files_committed_in(tree, &since)?.into_iter().collect();
        let holds = files.contains(&change.path);
        self.files_of_the_last.insert(since.len(), files);
        Ok(holds)
    }
}

impl Others {
    pub fn in_tree(
        state_dir: &Path,
        tree: &WorkTree,
        own: &Session,
        open: &BTreeSet<Session>,
    ) -> anyhow::Result<Others> {
        let sessions: BTreeSet<Session> = open
            .iter()
            .filter(|session| *session != own)
            .cloned()
            .collect();
        let kept = Notes::in_state(state_dir);
        let mut notes = Vec::new();
        if !sessions.is_empty() {
            Looker::while_others_run(&Folder::of(state_dir), tree, own)?;
            for session in &sessions {
                notes.extend(kept.of(session)?);
            }
        }
        Ok(Others {
            tree: tree.clone(),
            own: kept.of(own)?,
            sessions,
            notes,
        })
    }

    pub fn have_worked(&self) -> Vec<Worked> {
        self.notes
            .iter()
            .filter_map(|note| {
                let changed = self.changed_by(note);
                let commits: Vec<&Whose> = note
                    .committed
                    .iter()
                    .filter(|commit| commit.work_tree == self.tree.folder())
                    .map(|commit| &commit.whose)
                    .collect();
                let files: BTreeSet<&PathBuf> =
                    changed.iter().map(|changed| &changed.path).collect();
                let mut all = changed
                    .iter()
                    .map(|changed| &changed.whose)
                    .chain(commits.iter().copied())
                    .peekable();
                all.peek()?;
                Some(Worked {
                    session: note.session.clone(),
                    surely: all.any(|whose| self.is_surely_anothers(whose)),
                    commits: commits.len(),
                    files: files.into_iter().cloned().collect(),
                })
            })
            .collect()
    }

    pub fn have_uncommitted(&self, files: &[PathBuf]) -> anyhow::Result<Vec<Left>> {
        let asked: BTreeSet<&PathBuf> = files.iter().collect();
        let mut since = SinceCommitted {
            commits: commits_made(&self.tree)?.unwrap_or_default(),
            files_of_the_last: BTreeMap::new(),
        };
        let mut all = Vec::new();
        for note in &self.notes {
            let mut by_file: BTreeMap<&PathBuf, Vec<&Changed>> = BTreeMap::new();
            for changed in self.changed_by(note) {
                if asked.contains(&changed.path) {
                    by_file.entry(&changed.path).or_default().push(changed);
                }
            }
            let mut left = Left {
                session: note.session.clone(),
                files: Vec::new(),
                surely: false,
            };
            for (file, changes) in by_file {
                let Some(last) = changes.last() else {
                    continue;
                };
                if self.is_still_there(last, &mut since)? {
                    left.files.push(file.clone());
                    left.surely |= changes
                        .iter()
                        .any(|changed| self.is_surely_anothers(&changed.whose));
                }
            }
            if !left.files.is_empty() {
                all.push(left);
            }
        }
        Ok(all)
    }

    pub fn own_among(&self, files: &[PathBuf]) -> Vec<PathBuf> {
        let own: BTreeSet<&PathBuf> = self
            .own
            .iter()
            .flat_map(|note| self.changed_by(note))
            .map(|changed| &changed.path)
            .collect();
        files
            .iter()
            .filter(|file| own.contains(file))
            .cloned()
            .collect()
    }

    fn changed_by<'n>(&self, note: &'n Note) -> Vec<&'n Changed> {
        note.changed
            .iter()
            .filter(|changed| changed.work_tree == self.tree.folder())
            .collect()
    }

    fn is_surely_anothers(&self, whose: &Whose) -> bool {
        match whose {
            Whose::Its => true,
            Whose::PerhapsIts => false,
            Whose::OneOf(could) => could.iter().all(|session| self.sessions.contains(session)),
        }
    }

    fn is_still_there(&self, last: &Changed, since: &mut SinceCommitted) -> anyhow::Result<bool> {
        let is_known = last.content != Content::NotRead;
        if is_known && content_of(&last.file())? == last.content {
            return Ok(true);
        }
        if is_known && content_in_head(&self.tree, &last.path) == last.content {
            return Ok(false);
        }
        Ok(!since.holds(&self.tree, last)?)
    }
}

fn content_in_head(tree: &WorkTree, path: &Path) -> Content {
    let Some(path) = path.to_str() else {
        return Content::NotRead;
    };
    let blob = tree.git(&["cat-file", "blob", &format!("HEAD:{path}")], None, None);
    blob.map_or(Content::Deleted, |blob| {
        Content::Sha256(format!("{:x}", Sha256::digest(&blob)))
    })
}
