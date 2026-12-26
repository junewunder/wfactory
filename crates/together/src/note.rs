use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use wf::first_look::work_tree_holding;
use wf::hook::{App, Event};

use crate::calls::Calls;
use crate::kept::{Folder, Locked, as_file_name};
use crate::known::KnownFiles;
use crate::on_disk::{changed_at, look_at};
use crate::path_text;

const NOTES: &str = "notes";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Session {
    pub app: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    Deleted,
    Sha256(String),
    NotRead,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Whose {
    Its,
    PerhapsIts,
    OneOf(Vec<Session>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    pub work_tree: PathBuf,
    #[serde(with = "path_text")]
    pub path: PathBuf,
    pub at: Timestamp,
    pub content: Content,
    pub whose: Whose,
    #[serde(default)]
    pub most_likely: Option<Session>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Read {
    #[serde(with = "path_text")]
    pub file: PathBuf,
    pub at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookedAfter {
    pub call: String,
    #[serde(with = "path_text")]
    pub work_tree: PathBuf,
    pub at: Timestamp,
    pub had_ended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub session: Session,
    pub changed: Vec<Changed>,
    pub read: Vec<Read>,
    #[serde(default)]
    pub looked_after: Vec<LookedAfter>,
}

#[derive(Debug, Default)]
pub struct Found {
    pub changed: Vec<Changed>,
    pub looked_after: Vec<LookedAfter>,
}

pub struct Notes {
    folder: Folder,
}

impl Session {
    pub fn new(app: App, id: &str) -> Session {
        Session {
            app: app.to_string(),
            id: id.to_owned(),
        }
    }

    pub fn of(event: &Event) -> Session {
        Session::new(event.app, &event.session)
    }

    pub(crate) fn file(&self) -> String {
        format!("{NOTES}/{}", self.file_name())
    }

    pub(crate) fn file_name(&self) -> String {
        format!(
            "{}.{}.json",
            as_file_name(&self.app),
            as_file_name(&self.id)
        )
    }
}

impl Changed {
    pub fn file(&self) -> PathBuf {
        self.work_tree.join(&self.path)
    }

    fn has_the_same_maker_as(&self, other: &Changed) -> bool {
        self.whose == other.whose && self.most_likely == other.most_likely
    }

    pub(crate) fn is_by(&self, session: &Session, noted_for: &Session) -> bool {
        match &self.whose {
            Whose::OneOf(_) => self.most_likely.as_ref() == Some(session),
            Whose::Its | Whose::PerhapsIts => session == noted_for,
        }
    }
}

impl Note {
    fn empty(session: &Session) -> Note {
        Note {
            session: session.clone(),
            changed: Vec::new(),
            read: Vec::new(),
            looked_after: Vec::new(),
        }
    }

    fn add_looks(&mut self, added: Vec<LookedAfter>) {
        self.looked_after
            .retain(|known| !added.iter().any(|look| look.call == known.call));
        self.looked_after.extend(added);
    }

    pub fn last_change_of(&self, file: &Path) -> Option<&Changed> {
        let (tree, place) = work_tree_holding(file)?;
        self.changed
            .iter()
            .rfind(|changed| changed.path == place && changed.work_tree == tree.folder())
    }

    fn add_changes(&mut self, added: Vec<Changed>) {
        let mut last: HashMap<(PathBuf, PathBuf), usize> = self
            .changed
            .iter()
            .enumerate()
            .map(|(nth, changed)| ((changed.work_tree.clone(), changed.path.clone()), nth))
            .collect();
        for changed in added {
            let file = (changed.work_tree.clone(), changed.path.clone());
            match last.get(&file).and_then(|nth| self.changed.get_mut(*nth)) {
                Some(known) if known.has_the_same_maker_as(&changed) => *known = changed,
                _ => {
                    last.insert(file, self.changed.len());
                    self.changed.push(changed);
                }
            }
        }
    }
}

impl Notes {
    pub(crate) fn in_folder(folder: &Folder) -> Notes {
        Notes {
            folder: folder.clone(),
        }
    }

    pub fn in_state(state_dir: &Path) -> Notes {
        Notes {
            folder: Folder::of(state_dir),
        }
    }

    pub fn of(&self, session: &Session) -> anyhow::Result<Option<Note>> {
        self.folder.read(&session.file())
    }

    pub fn all(&self) -> anyhow::Result<Vec<Note>> {
        self.written_since(i64::MIN)
    }

    pub(crate) fn written_since(&self, since: i64) -> anyhow::Result<Vec<Note>> {
        let dir = self.folder.path(NOTES);
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let unread = || format!("cannot list {}", dir.display());
        let mut notes = Vec::new();
        for entry in dir.read_dir().with_context(unread)? {
            let entry = entry.with_context(unread)?;
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| name.ends_with(".json")) else {
                continue;
            };
            let is_older = look_at(&entry.path())?.is_none_or(|note| changed_at(&note) < since);
            if is_older {
                continue;
            }
            notes.extend(self.folder.read(&format!("{NOTES}/{name}"))?);
        }
        notes.sort_by(|one: &Note, other: &Note| one.session.cmp(&other.session));
        Ok(notes)
    }

    pub fn forget(&self, session: &Session) -> anyhow::Result<bool> {
        if !self.folder.path("").exists() {
            return Ok(false);
        }
        let locked = self.folder.lock()?;
        Calls::forget_those_of(&locked, session)?;
        let knew_files = locked.remove(&KnownFiles::file_of(session))?;
        Ok(locked.remove(&session.file())? || knew_files)
    }
}

pub fn read_or_empty(locked: &Locked<'_>, session: &Session) -> anyhow::Result<Note> {
    Ok(locked
        .read(&session.file())?
        .unwrap_or_else(|| Note::empty(session)))
}

pub fn add_what_a_look_found(
    locked: &Locked<'_>,
    session: &Session,
    found: Found,
) -> anyhow::Result<()> {
    if locked.keeps_nothing_of(&session.id) {
        return Ok(());
    }
    let mut note = read_or_empty(locked, session)?;
    note.add_changes(found.changed);
    note.add_looks(found.looked_after);
    locked.write(&session.file(), &note)
}

pub fn add_reads(
    locked: &Locked<'_>,
    session: &Session,
    files: Vec<PathBuf>,
    at: Timestamp,
) -> anyhow::Result<()> {
    if locked.keeps_nothing_of(&session.id) {
        return Ok(());
    }
    let mut note = read_or_empty(locked, session)?;
    note.read.retain(|read| !files.contains(&read.file));
    note.read
        .extend(files.into_iter().map(|file| Read { file, at }));
    locked.write(&session.file(), &note)
}
