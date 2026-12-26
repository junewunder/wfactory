use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use wf::first_look::work_tree_holding;
use wf::hook::{App, Event};

use crate::calls::Calls;
use crate::kept::{Folder, Locked, as_file_name};
use crate::known::KnownFiles;
use crate::move_out::Move;
use crate::path_text::{self, AnyPath};
use crate::shared::Heard;

const NOTES: &str = "notes";
const EARLIER_VERSIONS_AT_MOST: usize = 32;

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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Likely {
    #[default]
    Less,
    AsMuchAs(Vec<Session>),
    Most,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub at: Timestamp,
    pub content: Content,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    pub work_tree: PathBuf,
    #[serde(with = "path_text")]
    pub path: PathBuf,
    pub at: Timestamp,
    pub content: Content,
    #[serde(default)]
    pub mode: Option<u32>,
    pub whose: Whose,
    #[serde(default)]
    pub most_likely: Option<Session>,
    #[serde(default)]
    pub named_by_its_call: bool,
    #[serde(default)]
    pub likely: Likely,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<Version>,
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
pub struct Made {
    pub id: String,
    pub at: Timestamp,
    pub whose: Whose,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOf {
    pub session: Session,
    pub surely: bool,
    pub files: Vec<AnyPath>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MadeCommit {
    pub id: String,
    pub at: Timestamp,
    pub whose: Whose,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<String>,
    #[serde(default)]
    pub files: Vec<AnyPath>,
    #[serde(default)]
    pub files_left_out: usize,
    #[serde(default)]
    pub replaced: Vec<String>,
    #[serde(default)]
    pub only_replays: bool,
    #[serde(default)]
    pub holds: Vec<WorkOf>,
    #[serde(default)]
    pub its_call_was_in_that_tree: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Committed {
    pub work_tree: PathBuf,
    pub id: String,
    pub at: Timestamp,
    pub whose: Whose,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub session: Session,
    pub changed: Vec<Changed>,
    pub read: Vec<Read>,
    #[serde(default)]
    pub looked_after: Vec<LookedAfter>,
    #[serde(default)]
    pub stashes: Vec<Made>,
    #[serde(default)]
    pub commits: Vec<MadeCommit>,
    #[serde(default)]
    pub committed: Vec<Committed>,
}

#[derive(Debug, Default)]
pub struct Found {
    pub changed: Vec<Changed>,
    pub committed: Vec<Committed>,
    pub looked_after: Vec<LookedAfter>,
    pub stashes: Vec<Made>,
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
    pub fn may_be_another_sessions(&self) -> bool {
        matches!(self.whose, Whose::OneOf(_)) && !self.named_by_its_call
    }

    pub fn is_surely_its(&self) -> bool {
        self.whose == Whose::Its || self.likely == Likely::Most
    }

    pub fn file(&self) -> PathBuf {
        self.work_tree.join(&self.path)
    }

    pub(crate) fn is_by(&self, session: &Session, noted_for: &Session) -> bool {
        match &self.whose {
            Whose::OneOf(_) => self.most_likely.as_ref() == Some(session),
            Whose::Its | Whose::PerhapsIts => session == noted_for,
        }
    }

    pub(crate) fn versions(&self) -> impl Iterator<Item = Version> {
        let last = Version {
            at: self.at,
            content: self.content.clone(),
        };
        self.earlier.iter().cloned().chain([last])
    }

    pub(crate) fn may_be_by(&self, session: &Session) -> bool {
        !self.may_be_another_sessions()
            || self.most_likely.as_ref().is_none_or(|most| most == session)
    }

    fn is_known_as_well_as(&self, other: &Changed) -> bool {
        self.whose == other.whose
            && self.named_by_its_call == other.named_by_its_call
            && self.likely == other.likely
            && self.most_likely == other.most_likely
    }

    fn followed_by(&self, next: Changed) -> Changed {
        let mut earlier: Vec<Version> = self.versions().collect();
        let too_many = earlier.len().saturating_sub(EARLIER_VERSIONS_AT_MOST);
        earlier.drain(..too_many);
        Changed { earlier, ..next }
    }
}

impl Note {
    fn empty(session: &Session) -> Note {
        Note {
            session: session.clone(),
            changed: Vec::new(),
            read: Vec::new(),
            looked_after: Vec::new(),
            stashes: Vec::new(),
            commits: Vec::new(),
            committed: Vec::new(),
        }
    }

    fn add_looks(&mut self, added: Vec<LookedAfter>) {
        self.looked_after
            .retain(|known| !added.iter().any(|look| look.call == known.call));
        self.looked_after.extend(added);
    }

    fn add_commits(&mut self, added: Vec<Committed>) {
        self.committed.retain(|known| {
            !added
                .iter()
                .any(|made| made.id == known.id && made.work_tree == known.work_tree)
        });
        self.committed.extend(added);
    }

    fn add_made(&mut self, made: MadeCommit) {
        match self.commits.iter_mut().find(|known| known.id == made.id) {
            None => self.commits.push(made),
            Some(known) => {
                for replaced in made.replaced {
                    if !known.replaced.contains(&replaced) {
                        known.replaced.push(replaced);
                    }
                }
            }
        }
    }

    pub fn last_change_of(&self, file: &Path) -> Option<&Changed> {
        let (tree, place) = work_tree_holding(file)?;
        self.changed
            .iter()
            .rfind(|changed| changed.path == place && changed.work_tree == tree.folder())
    }

    pub(crate) fn changes_of<'a>(
        &'a self,
        tree: &'a Path,
        path: &'a Path,
    ) -> impl Iterator<Item = &'a Changed> {
        self.changed
            .iter()
            .filter(move |changed| changed.path == path && changed.work_tree == tree)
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
                Some(known) if known.is_known_as_well_as(&changed) => {
                    *known = known.followed_by(changed);
                }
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

    pub fn has_some(&self) -> bool {
        self.folder.path(NOTES).exists()
    }

    pub fn of(&self, session: &Session) -> anyhow::Result<Option<Note>> {
        self.folder.read(&session.file())
    }

    pub fn all(&self) -> anyhow::Result<Vec<Note>> {
        self.written_since(i64::MIN)
    }

    pub fn all_that_may_follow(&self, change: Timestamp) -> anyhow::Result<Vec<Note>> {
        self.written_since(i64::try_from(change.as_nanosecond()).unwrap_or(i64::MIN))
    }

    pub(crate) fn written_since(&self, since: i64) -> anyhow::Result<Vec<Note>> {
        let mut notes: Vec<Note> = self.folder.read_all_written_since(NOTES, since)?;
        notes.sort_by(|one: &Note, other: &Note| one.session.cmp(&other.session));
        Ok(notes)
    }

    pub fn forget(&self, session: &Session) -> anyhow::Result<bool> {
        if !self.folder.path("").exists() {
            return Ok(false);
        }
        let locked = self.folder.lock()?;
        Calls::forget_those_of(&locked, session)?;
        Move::forget_those_of(&locked, session)?;
        let had_notices = Heard::forget(&locked, session)?;
        let knew_files = locked.remove(&KnownFiles::file_of(session))?;
        Ok(locked.remove(&session.file())? || had_notices || knew_files)
    }
}

pub fn read_or_empty(locked: &Locked<'_>, session: &Session) -> anyhow::Result<Note> {
    Ok(locked
        .read(&session.file())?
        .unwrap_or_else(|| Note::empty(session)))
}

fn add_those_not_known(known: &mut Vec<Made>, found: Vec<Made>) {
    for made in found {
        if !known.iter().any(|known| known.id == made.id) {
            known.push(made);
        }
    }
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
    add_those_not_known(&mut note.stashes, found.stashes);
    note.add_commits(found.committed);
    locked.write(&session.file(), &note)
}

pub fn all(locked: &Locked<'_>) -> anyhow::Result<Vec<Note>> {
    locked.read_all(NOTES)
}

pub fn add_commits_made(
    locked: &Locked<'_>,
    session: &Session,
    made: Vec<MadeCommit>,
) -> anyhow::Result<()> {
    if locked.keeps_nothing_of(&session.id) {
        return Ok(());
    }
    let mut note = read_or_empty(locked, session)?;
    for made in made {
        note.add_made(made);
    }
    locked.write(&session.file(), &note)
}

pub fn changes_are_now_in(
    locked: &Locked<'_>,
    session: &Session,
    (from, to): (&Path, &Path),
    files: &HashSet<&Path>,
) -> anyhow::Result<()> {
    let mut note = read_or_empty(locked, session)?;
    for changed in &mut note.changed {
        if changed.work_tree == from && files.contains(changed.path.as_path()) {
            changed.work_tree = to.to_path_buf();
        }
    }
    if locked.keeps_nothing_of(&session.id) {
        return Ok(());
    }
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
