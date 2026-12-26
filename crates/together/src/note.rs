use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use wf::first_look::work_tree_holding;
use wf::hook::{App, Event};

use crate::calls::Calls;
use crate::kept::{Folder, Locked, as_file_name};
use crate::known::KnownFiles;
use crate::look::STARTS;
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_at: Option<Timestamp>,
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
        let first_dropped = earlier.drain(..too_many).next().map(|version| version.at);
        Changed {
            earlier,
            first_at: self.first_at.or(first_dropped),
            ..next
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

    pub fn first_change_of(
        &self,
        path: &Path,
        until: Option<Timestamp>,
        is_of_the_repository: impl Fn(&Path) -> bool,
    ) -> Option<Timestamp> {
        let is_in_time =
            |at: &Timestamp| until.is_none_or(|until| at.as_second() <= until.as_second());
        self.changed
            .iter()
            .filter(|changed| {
                changed.path == path
                    && changed.may_be_by(&self.session)
                    && is_of_the_repository(&changed.work_tree)
            })
            .flat_map(|changed| {
                let versions = changed.versions().map(|version| version.at);
                versions.chain(changed.first_at)
            })
            .filter(is_in_time)
            .min()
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
        let knew_start = locked.remove(&session.file_in(STARTS))?;
        Ok(locked.remove(&session.file())? || had_notices || knew_files || knew_start)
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::Timestamp;
    use wf::hook::App;

    use super::{Changed, Content, EARLIER_VERSIONS_AT_MOST, Likely, Note, Session, Whose};

    #[test]
    fn the_first_change_of_a_file_is_known_after_its_version_is_dropped() {
        let at = |second| Timestamp::from_second(second).unwrap();
        let changed = |second| Changed {
            work_tree: "/repo".into(),
            path: "file".into(),
            at: at(second),
            content: Content::NotRead,
            mode: None,
            whose: Whose::Its,
            most_likely: None,
            named_by_its_call: false,
            likely: Likely::Most,
            earlier: Vec::new(),
            first_at: None,
        };
        let mut note = Note::empty(&Session::new(App::ClaudeCode, "one"));
        for second in 1..100 {
            note.add_changes(vec![changed(second)]);
        }
        assert_eq!(note.changed[0].earlier.len(), EARLIER_VERSIONS_AT_MOST);
        let first = |path: &str, until| note.first_change_of(Path::new(path), until, |_| true);
        assert_eq!(first("file", None), Some(at(1)));
        assert_eq!(first("file", Some(at(1))), Some(at(1)));
        assert_eq!(first("file", Some(at(0))), None);
        assert_eq!(first("other", None), None);
    }
}
