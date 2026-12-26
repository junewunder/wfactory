use std::collections::HashMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use wf::first_look::work_tree_holding;
use wf::hook::{App, Event};

use crate::calls::Calls;
use crate::kept::{Folder, Locked, as_file_name};
use crate::path_text;
use crate::shared::Heard;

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
    pub is_likeliest: bool,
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
        self.file_in(NOTES)
    }

    pub(crate) fn file_in(&self, folder: &str) -> String {
        format!(
            "{folder}/{}.{}.json",
            as_file_name(&self.app),
            as_file_name(&self.id)
        )
    }
}

impl Changed {
    pub fn file(&self) -> PathBuf {
        self.work_tree.join(&self.path)
    }

    pub fn is_most_likely_its(&self) -> bool {
        self.whose == Whose::Its || self.is_likeliest
    }

    fn is_known_as_well_as(&self, other: &Changed) -> bool {
        self.whose == other.whose && self.is_likeliest == other.is_likeliest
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

    pub(crate) fn last_likely_change_of(&self, tree: &Path, path: &Path) -> Option<&Changed> {
        self.changed
            .iter()
            .filter(|changed| changed.path == path && changed.work_tree == tree)
            .filter(|changed| changed.is_most_likely_its())
            .max_by_key(|changed| changed.at)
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
                Some(known) if known.is_known_as_well_as(&changed) => *known = changed,
                _ => {
                    last.insert(file, self.changed.len());
                    self.changed.push(changed);
                }
            }
        }
    }
}

impl Notes {
    pub fn in_state(state_dir: &Path) -> Notes {
        Notes {
            folder: Folder::of(state_dir),
        }
    }

    pub fn of(&self, session: &Session) -> anyhow::Result<Option<Note>> {
        self.folder.read(&session.file())
    }

    pub fn all(&self) -> anyhow::Result<Vec<Note>> {
        let mut notes: Vec<Note> = self.folder.read_all(NOTES)?;
        notes.sort_by(|one: &Note, other: &Note| one.session.cmp(&other.session));
        Ok(notes)
    }

    pub fn forget(&self, session: &Session) -> anyhow::Result<bool> {
        if !self.folder.path("").exists() {
            return Ok(false);
        }
        let locked = self.folder.lock()?;
        Calls::forget_those_of(&locked, session)?;
        let had_notices = Heard::forget(&locked, session)?;
        Ok(locked.remove(&session.file())? || had_notices)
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
