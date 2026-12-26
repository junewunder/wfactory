use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{Seek, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use anyhow::Context;
use store::Store;
use wf::Hand;
use wf::first_look::WorkTree;
use wf::hook::Event;

use crate::note::{Changed, Content, Note, Notes, Session};
use crate::on_disk::{content_of, content_of_bytes};

const FILES_ASKED_AT_ONCE: usize = 5_000;
const NOT_THERE: &[u8] = b" missing";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compared {
    WithTheLastCommit,
    WithTheCommitBeforeIt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    NoSessions,
    Own,
    Others(Vec<Session>),
    Shared(Vec<Session>),
    OwnOrAnothers,
}

#[derive(Debug, Default)]
pub struct Beside {
    own: Vec<Changed>,
    others: Vec<Note>,
}

impl Compared {
    fn revision(self) -> &'static str {
        match self {
            Compared::WithTheLastCommit => "HEAD",
            Compared::WithTheCommitBeforeIt => "HEAD~1",
        }
    }
}

impl Claim {
    pub fn is_by_another(&self) -> bool {
        !matches!(self, Claim::NoSessions | Claim::Own)
    }
}

impl Beside {
    pub fn of<S>(event: &Event, hand: &Hand<'_, S>) -> anyhow::Result<Beside> {
        let notes = Notes::in_state(hand.state_dir());
        let database = hand.state_dir().join(wf::DATABASE_FILE);
        if crate::is_of_a_lane(event) || !notes.has_some() || !database.exists() {
            return Ok(Beside::default());
        }
        let store = Store::open_to_read(&database)?;
        let own_session = Session::of(event);
        let own_process = event.app.session_process();
        let mut others = Vec::new();
        for opened in tracker::sessions_held_open(store.sql()?)? {
            let session = Session {
                app: opened.app.clone(),
                id: opened.session.clone(),
            };
            if session != own_session && opened.is_still_open_beside(own_process) {
                others.extend(notes.of(&session)?);
            }
        }
        others.retain(|note| !note.changed.is_empty());
        let own = match others.is_empty() {
            true => None,
            false => notes.of(&own_session)?,
        };
        Ok(Beside {
            own: own.map(|note| note.changed).unwrap_or_default(),
            others,
        })
    }

    pub fn is_alone(&self) -> bool {
        self.others.is_empty()
    }

    pub fn claims(
        &self,
        tree: &Path,
        files: &[&Path],
        compared: Compared,
    ) -> anyhow::Result<Vec<Claim>> {
        let nobodys = || vec![Claim::NoSessions; files.len()];
        if self.is_alone() {
            return Ok(nobodys());
        }
        let Some(tree) = WorkTree::around(tree) else {
            return Ok(nobodys());
        };
        let asked: HashSet<&Path> = files.iter().copied().collect();
        let is_asked = |changed: &&Changed| {
            changed.work_tree == tree.folder() && asked.contains(changed.path.as_path())
        };
        let by_others: Vec<(&Session, &Changed)> = self
            .others
            .iter()
            .flat_map(|note| {
                let changed = note.changed.iter().filter(is_asked);
                changed.map(|changed| (&note.session, changed))
            })
            .collect();
        if by_others.is_empty() {
            return Ok(nobodys());
        }
        let own: Vec<&Changed> = self.own.iter().filter(is_asked).collect();
        let others_changes = by_others.iter().map(|(_, changed)| *changed);
        let committed = Committed::among(
            &tree,
            &own.iter()
                .copied()
                .chain(others_changes)
                .collect::<Vec<_>>(),
            compared,
        )?;
        let mut claims: HashMap<&Path, Claimed<'_>> = HashMap::new();
        for changed in own {
            if !committed.has(changed) {
                let claimed = claims.entry(&changed.path).or_default();
                claimed.is_own = true;
                claimed.is_surely_own |= !changed.may_be_another_sessions();
            }
        }
        for (session, changed) in by_others {
            if !committed.has(changed) {
                let claimed = claims.entry(&changed.path).or_default();
                claimed.others.insert(session);
                if !changed.may_be_another_sessions() {
                    claimed.surely_others.insert(session);
                }
            }
        }
        Ok(files
            .iter()
            .map(|file| claims.remove(file).unwrap_or_default().settled())
            .collect())
    }
}

#[derive(Debug, Default)]
struct Claimed<'a> {
    is_own: bool,
    is_surely_own: bool,
    others: BTreeSet<&'a Session>,
    surely_others: BTreeSet<&'a Session>,
}

impl Claimed<'_> {
    fn settled(self) -> Claim {
        let all = |sessions: BTreeSet<&Session>| sessions.into_iter().cloned().collect();
        if self.others.is_empty() {
            return if self.is_own {
                Claim::Own
            } else {
                Claim::NoSessions
            };
        }
        match (self.is_surely_own, self.surely_others.is_empty()) {
            (true, true) => Claim::Own,
            (true, false) => Claim::Shared(all(self.surely_others)),
            (false, false) => Claim::Others(all(self.surely_others)),
            (false, true) if self.is_own => Claim::OwnOrAnothers,
            (false, true) => Claim::Others(all(self.others)),
        }
    }
}

struct Committed {
    on_disk: HashMap<PathBuf, Content>,
    last_commit_at: HashMap<PathBuf, i64>,
    in_the_commit: HashMap<PathBuf, Content>,
}

impl Committed {
    fn among(
        tree: &WorkTree,
        changes: &[&Changed],
        compared: Compared,
    ) -> anyhow::Result<Committed> {
        let mut on_disk = HashMap::new();
        for changed in changes {
            if !on_disk.contains_key(&changed.path) {
                on_disk.insert(changed.path.clone(), content_of(&changed.file())?);
            }
        }
        let mut committed = Committed {
            on_disk,
            last_commit_at: HashMap::new(),
            in_the_commit: HashMap::new(),
        };
        let gone_on: Vec<&Changed> = changes
            .iter()
            .copied()
            .filter(|changed| !committed.is_still_there(changed))
            .collect();
        let first = gone_on.iter().map(|changed| changed.at.as_second()).min();
        let (Some(first), true) = (first, has_commit(tree, compared.revision())?) else {
            return Ok(committed);
        };
        let files: BTreeSet<&Path> = gone_on
            .iter()
            .map(|changed| changed.path.as_path())
            .collect();
        let files: Vec<&Path> = files.into_iter().collect();
        for files in files.chunks(FILES_ASKED_AT_ONCE) {
            committed.reads_the_log(tree, compared.revision(), first, files)?;
            committed.reads_the_files(tree, compared.revision(), files)?;
        }
        Ok(committed)
    }

    fn is_still_there(&self, changed: &Changed) -> bool {
        changed.content != Content::NotRead
            && self.on_disk.get(&changed.path) == Some(&changed.content)
    }

    fn has(&self, changed: &Changed) -> bool {
        if self.is_still_there(changed) {
            return false;
        }
        let was_committed_since = self
            .last_commit_at
            .get(&changed.path)
            .is_some_and(|at| *at > changed.at.as_second());
        was_committed_since
            || (changed.content != Content::NotRead
                && self.in_the_commit.get(&changed.path) == Some(&changed.content))
    }

    fn reads_the_log(
        &mut self,
        tree: &WorkTree,
        revision: &str,
        since: i64,
        files: &[&Path],
    ) -> anyhow::Result<()> {
        let since = format!("--max-age={since}");
        let mut asked = vec![
            "log",
            "--format=%ct",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "-m",
            "--first-parent",
            &since,
            revision,
            "--",
        ];
        asked.extend(files.iter().filter_map(|file| file.to_str()));
        let answer = tree.git(&asked, None, None)?;
        let mut parts = answer.split(|byte| *byte == 0);
        let mut at = None;
        while let Some(part) = parts.next() {
            let line = part.trim_ascii();
            if line.starts_with(b":") {
                if let (Some(at), Some(path)) = (at, parts.next()) {
                    let last = self.last_commit_at.entry(path_of(path)).or_insert(at);
                    *last = at.max(*last);
                }
            } else if !line.is_empty() {
                let second = String::from_utf8_lossy(line);
                at = Some(second.parse().with_context(|| {
                    format!("cannot read the time of a commit in git's line {second:?}")
                })?);
            }
        }
        Ok(())
    }

    fn reads_the_files(
        &mut self,
        tree: &WorkTree,
        revision: &str,
        files: &[&Path],
    ) -> anyhow::Result<()> {
        let files: Vec<&Path> = files
            .iter()
            .copied()
            .filter(|file| !file.as_os_str().as_bytes().contains(&b'\n'))
            .collect();
        let mut names = Vec::new();
        for file in &files {
            names.extend(
                [
                    revision.as_bytes(),
                    b":",
                    file.as_os_str().as_bytes(),
                    b"\n",
                ]
                .concat(),
            );
        }
        let answer = tree.git(&["cat-file", "--batch"], None, Some(to_read(&names)?))?;
        let mut rest = answer.as_slice();
        for file in files {
            let unread = || format!("cannot read what git says of {}", file.display());
            let name = [
                revision.as_bytes(),
                b":",
                file.as_os_str().as_bytes(),
                NOT_THERE,
            ]
            .concat();
            if let Some(after) = rest.strip_prefix(name.as_slice()) {
                self.in_the_commit
                    .insert(file.to_path_buf(), Content::Deleted);
                rest = after.get(1..).with_context(unread)?;
                continue;
            }
            let end = rest.iter().position(|byte| *byte == b'\n');
            let (head, after) = rest.split_at(end.with_context(unread)?);
            let head = String::from_utf8_lossy(head);
            let mut words = head.split(' ').skip(1);
            let is_a_file = words.next() == Some("blob");
            let Some(size) = words.next() else {
                rest = after.get(1..).with_context(unread)?;
                continue;
            };
            let size: usize = size.parse().with_context(unread)?;
            let bytes = after.get(1..=size).with_context(unread)?;
            if is_a_file {
                self.in_the_commit
                    .insert(file.to_path_buf(), content_of_bytes(bytes));
            }
            rest = after.get(size + 2..).with_context(unread)?;
        }
        Ok(())
    }
}

fn has_commit(tree: &WorkTree, revision: &str) -> anyhow::Result<bool> {
    let name = format!("{revision}^{{commit}}\n");
    let answer = tree.git(
        &["cat-file", "--batch-check"],
        None,
        Some(to_read(name.as_bytes())?),
    )?;
    Ok(!answer.trim_ascii_end().ends_with(NOT_THERE))
}

fn to_read(text: &[u8]) -> anyhow::Result<File> {
    let mut file = tempfile::tempfile().context("cannot make a file for git to read")?;
    file.write_all(text)
        .and_then(|()| file.rewind())
        .context("cannot write what git should read")?;
    Ok(file)
}

fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec()))
}
