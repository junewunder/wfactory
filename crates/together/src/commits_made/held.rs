use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use wf::first_look::WorkTree;

use crate::git::{FileOfACommit, commits_that_changed};
use crate::logs::Line;
use crate::note::{Changed, Content, Note, Session, Version, WorkOf};
use crate::path_text::AnyPath;
use crate::shared::taken::Taken;

const FILES_ASKED_AT_ONCE: usize = 1_000;

pub struct Holding<'n> {
    pub tree: &'n WorkTree,
    pub notes: &'n [Note],
}

struct Before<'n> {
    session: &'n Session,
    changed: &'n Changed,
    versions: Vec<Version>,
}

impl Holding<'_> {
    pub fn work_in(
        &self,
        commit: &Line,
        work_tree: &Path,
        files: &BTreeSet<&PathBuf>,
        makers: &BTreeSet<&Session>,
    ) -> anyhow::Result<Vec<WorkOf>> {
        let second = commit.at.as_second();
        let mut by_file: BTreeMap<&Path, Vec<Before<'_>>> = BTreeMap::new();
        for note in self.notes {
            let session = &note.session;
            for changed in &note.changed {
                if changed.work_tree != work_tree
                    || !files.contains(&changed.path)
                    || !changed.may_be_by(session)
                {
                    continue;
                }
                let versions: Vec<Version> = changed
                    .versions()
                    .filter(|version| version.at.as_second() <= second)
                    .collect();
                if !versions.is_empty() {
                    by_file.entry(&changed.path).or_default().push(Before {
                        session,
                        changed,
                        versions,
                    });
                }
            }
        }
        let all: BTreeSet<&Session> = by_file.values().flatten().map(|own| own.session).collect();
        if all.is_empty() || (all.len() == 1 && all.is_subset(makers) && makers.len() == 1) {
            return Ok(Vec::new());
        }
        let oldest = by_file
            .values()
            .flatten()
            .flat_map(|before| &before.versions)
            .map(|version| version.at.as_second())
            .min()
            .unwrap_or(second);
        let named: Vec<&str> = by_file.keys().filter_map(|path| path.to_str()).collect();
        let mut history: BTreeMap<PathBuf, Vec<FileOfACommit>> = BTreeMap::new();
        for named in named.chunks(FILES_ASKED_AT_ONCE) {
            for of_file in commits_that_changed(self.tree, &commit.to, named, oldest)? {
                let of_path = history.entry(of_file.path.clone()).or_default();
                of_path.push(of_file);
            }
        }
        let mut found: BTreeMap<&Session, WorkOf> = BTreeMap::new();
        for (path, changes) in by_file {
            let (own, earlier): (Vec<FileOfACommit>, Vec<FileOfACommit>) = history
                .remove(path)
                .unwrap_or_default()
                .into_iter()
                .partition(|of_file| of_file.commit == commit.to);
            let mut every: Vec<Version> = changes
                .iter()
                .flat_map(|before| before.versions.iter().cloned())
                .collect();
            every.sort_by_key(|version| version.at);
            let taken = Taken::by(self.tree, &earlier, &every, || match own.first() {
                Some(of_file) => of_file.content(self.tree),
                None => Ok(Content::NotRead),
            })?;
            for before in changes {
                if before.versions.iter().all(|version| taken.has(version)) {
                    continue;
                }
                let work = found.entry(before.session).or_insert_with(|| WorkOf {
                    session: before.session.clone(),
                    surely: false,
                    files: Vec::new(),
                });
                work.surely |= !before.changed.may_be_another_sessions();
                let path = AnyPath(path.to_path_buf());
                if !work.files.contains(&path) {
                    work.files.push(path);
                }
            }
        }
        Ok(found.into_values().collect())
    }
}
