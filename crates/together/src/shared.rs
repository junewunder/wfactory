mod heard;
mod open;
pub mod taken;
mod words;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use wf::first_look::{WorkTree, work_tree_holding};
use wf::hook::{Answer, Event, Handler, Moment, StateDir};
use wf::{Factory, Hand};

use crate::git::uncommitted_among;
use crate::kept::Folder;
use crate::note::{Changed, Likely, Note, Notes, Session, Version, Whose};
use crate::{changed_by_this_call, is_of_a_lane, looks_after, register};

pub use self::heard::{Heard, SHARED};
use self::open::OpenSessions;
use self::taken::Taken;
use self::words::{Requests, SharedFile, start_of_its_request, told};

pub const SHARED_FILES: &str = "files two sessions change";
const AN_ANSWER_IS_GIVEN_WITHIN: Duration = Duration::from_millis(50);

pub fn tells_of_shared_files(factory: Factory) -> Factory {
    register(factory).on_hook_where(
        SHARED_FILES,
        is_concerned_by,
        Handler::WithoutStore(tell_both),
    )
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct File {
    work_tree: PathBuf,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct Change {
    version: Version,
    is_sure: bool,
}

impl Change {
    fn is_the_same_as(&self, other: &Change) -> bool {
        self.version.at == other.version.at && !(self.is_sure && other.is_sure)
    }
}

enum Touch<C> {
    IsAboutToChange,
    Changed(Vec<C>),
}

type FamilyOf<'a> = dyn Fn(&Session) -> anyhow::Result<String> + 'a;
type Touched = BTreeMap<File, Touch<Changed>>;

struct Pair {
    file: File,
    other: Session,
    family: String,
    theirs: Vec<Change>,
    own: Touch<Change>,
}

impl Pair {
    fn changes(&self) -> impl Iterator<Item = &Change> {
        let own = match &self.own {
            Touch::IsAboutToChange => [].as_slice(),
            Touch::Changed(own) => own.as_slice(),
        };
        self.theirs.iter().chain(own)
    }

    fn keep_changes_that(&mut self, stand: impl Fn(&Change) -> bool) {
        self.theirs.retain(&stand);
        if let Touch::Changed(own) = &mut self.own {
            own.retain(&stand);
        }
    }

    fn shared(self) -> Option<Shared> {
        let Pair {
            file,
            other,
            family,
            theirs,
            own,
        } = self;
        let is_beside_an_own_one = |its: &Change| match &own {
            Touch::IsAboutToChange => true,
            Touch::Changed(own) => own.iter().any(|own| !own.is_the_same_as(its)),
        };
        let its = theirs
            .into_iter()
            .filter(is_beside_an_own_one)
            .max_by_key(|its| (its.is_sure, its.version.at))?;
        Some(Shared {
            file,
            other,
            family,
            changed_at: its.version.at,
            is_sure: its.is_sure,
        })
    }
}

#[derive(Debug, Clone)]
struct Shared {
    file: File,
    other: Session,
    family: String,
    changed_at: Timestamp,
    is_sure: bool,
}

fn is_concerned_by(event: &Event, state_dir: &StateDir) -> bool {
    if is_of_a_lane(event) {
        return false;
    }
    let is_waited_for = || {
        state_dir
            .find()
            .and_then(|dir| Heard::read(&Folder::of(&dir), &Session::of(event)))
            .map_or(true, |heard| heard.has_some_waiting())
    };
    match &event.moment {
        Moment::BeforeTool(call) => !event.app.edited_files(call).is_empty() || is_waited_for(),
        Moment::AfterTool { .. } => looks_after(event) || is_waited_for(),
        _ => false,
    }
}

fn tell_both(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    if is_of_a_lane(event) {
        return Ok(Answer::Nothing);
    }
    let session = Session::of(event);
    let can_be_told = event.agent_can_be_told_now();
    let touched = touched_by(event, hand)?;
    let folder = Folder::of(hand.state_dir());
    let heard = Heard::read(&folder, &session)?;
    let waiting = heard.waiting();
    if touched.is_empty() && (waiting.is_empty() || !can_be_told) {
        return Ok(Answer::Nothing);
    }
    let Some(open) = OpenSessions::read(hand.state_dir())? else {
        return Ok(Answer::Nothing);
    };
    let family_of = |session: &Session| open.first_of_the_family_of(session);

    let notes = Notes::in_state(hand.state_dir());
    let mut others: Vec<Note> = Vec::new();
    for other in open.beside(&session)? {
        others.extend(notes.of(&other)?);
    }
    let own = notes.of(&session)?;
    let pairs = pairs_of(&touched, &waiting, own.as_ref(), &others, &family_of)?;
    let shared = still_uncommitted(pairs, own.iter().chain(&others))?;
    if shared.is_empty() && waiting.is_empty() {
        return Ok(Answer::Nothing);
    }

    let mut requests = Requests::new();
    for file in shared.iter().filter(|_| can_be_told) {
        let was_told = heard.told_of(&file.file).any(|told| *told == file.other);
        if !was_told && !requests.contains_key(&file.other) {
            requests.insert(file.other.clone(), start_of_its_request(&file.other));
        }
    }
    let news = Telling {
        folder: &folder,
        session: &session,
        touched: &touched,
        waiting: &waiting,
        family_of: &family_of,
        can_still_be_told: &|| {
            let left = hand.time_left_to_answer();
            can_be_told && left.is_none_or(|left| left > AN_ANSWER_IS_GIVEN_WITHIN)
        },
    }
    .news_among(shared)?;
    if news.is_empty() {
        return Ok(Answer::Nothing);
    }
    let here = WorkTree::around(&event.folder);
    let files = news.into_iter().map(|news| SharedFile {
        name: name_of(&news.file, here.as_ref()),
        other: news.other,
        changed_at: news.changed_at,
        is_sure: news.is_sure,
    });
    Ok(Answer::ForAgent(told(
        files.collect(),
        &requests,
        hand.now(),
    )))
}

struct Telling<'a> {
    folder: &'a Folder,
    session: &'a Session,
    touched: &'a Touched,
    waiting: &'a [(Session, File)],
    family_of: &'a FamilyOf<'a>,
    can_still_be_told: &'a dyn Fn() -> bool,
}

impl Telling<'_> {
    fn news_among(&self, shared: Vec<Shared>) -> anyhow::Result<Vec<Shared>> {
        let locked = self.folder.lock()?;
        let mut heard = Heard::read(self.folder, self.session)?;
        for file in &shared {
            if matches!(self.touched.get(&file.file), Some(Touch::Changed(_))) {
                let mut other = Heard::read(self.folder, &file.other)?;
                if other.wait_to_tell(self.session, &file.file)? {
                    other.keep(&locked)?;
                }
            }
        }
        let mut untold = Vec::new();
        for file in one_of_each_family(shared) {
            let mut was_told = false;
            for told in heard.told_of(&file.file) {
                was_told |= (self.family_of)(told)? == file.family;
            }
            if !was_told {
                untold.push(file);
            }
        }
        for (other, file) in self.waiting {
            let stands = |untold: &Shared| untold.other == *other && untold.file == *file;
            if !untold.iter().any(stands) {
                heard.settle(other, file)?;
            }
        }
        for file in &untold {
            heard.wait_to_tell(&file.other, &file.file)?;
        }
        let is_told_now = !locked.keeps_nothing_of(&self.session.id) && (self.can_still_be_told)();
        if is_told_now {
            for file in &untold {
                heard.tell(&file.other, &file.file)?;
            }
        }
        heard.keep(&locked)?;
        Ok(if is_told_now { untold } else { Vec::new() })
    }
}

fn one_of_each_family(shared: Vec<Shared>) -> Vec<Shared> {
    let mut one: BTreeMap<(File, String), Shared> = BTreeMap::new();
    let rank = |file: &Shared| (file.is_sure, file.changed_at, file.other.id == file.family);
    for file in shared {
        let of = (file.file.clone(), file.family.clone());
        if one.get(&of).is_none_or(|known| rank(known) < rank(&file)) {
            one.insert(of, file);
        }
    }
    one.into_values().collect()
}

fn touched_by(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Touched> {
    let mut touched = Touched::new();
    match &event.moment {
        Moment::BeforeTool(call) if event.agent_can_be_told_now() => {
            for edited in event.app.edited_files(call) {
                if let Some((tree, path)) = work_tree_holding(&event.folder.join(edited)) {
                    let work_tree = tree.folder().to_path_buf();
                    touched.insert(File { work_tree, path }, Touch::IsAboutToChange);
                }
            }
        }
        Moment::AfterTool { .. } if looks_after(event) => {
            let mut changes: BTreeMap<File, Vec<Changed>> = BTreeMap::new();
            for changed in changed_by_this_call(event, hand)? {
                if changed.whose == Whose::Its || changed.likely != Likely::Less {
                    let file = File {
                        work_tree: changed.work_tree.clone(),
                        path: changed.path.clone(),
                    };
                    changes.entry(file).or_default().push(changed);
                }
            }
            let changed = |(file, changes)| (file, Touch::Changed(changes));
            touched.extend(changes.into_iter().map(changed));
        }
        _ => {}
    }
    Ok(touched)
}

fn changes_in<'a>(
    changed: impl IntoIterator<Item = &'a Changed>,
    family_of: &FamilyOf<'_>,
) -> anyhow::Result<Vec<Change>> {
    let mut changes = Vec::new();
    for changed in changed {
        let is_sure = match &changed.likely {
            Likely::Most => true,
            Likely::Less if changed.whose == Whose::Its => true,
            Likely::Less => continue,
            Likely::AsMuchAs(sessions) => {
                let mut families = BTreeSet::new();
                for session in sessions {
                    families.insert(family_of(session)?);
                }
                families.len() == 1
            }
        };
        let version = Version {
            at: changed.at,
            content: changed.content.clone(),
        };
        changes.push(Change { version, is_sure });
    }
    Ok(changes)
}

fn pairs_of(
    touched: &Touched,
    waiting: &[(Session, File)],
    own: Option<&Note>,
    others: &[Note],
    family_of: &FamilyOf<'_>,
) -> anyhow::Result<Vec<Pair>> {
    let of_note = |note: &Note, file: &File| {
        changes_in(note.changes_of(&file.work_tree, &file.path), family_of)
    };
    let mut pairs = Vec::new();
    for note in others {
        let other = &note.session;
        let waits = waiting.iter().filter(|(about, _)| about == other);
        let files: BTreeSet<&File> = touched.keys().chain(waits.map(|(_, file)| file)).collect();
        for file in files {
            let is_waiting = waiting.iter().any(|(of, at)| of == other && at == file);
            let own = match touched.get(file) {
                Some(Touch::IsAboutToChange) => Touch::IsAboutToChange,
                Some(Touch::Changed(now)) if !is_waiting => {
                    Touch::Changed(changes_in(now, family_of)?)
                }
                _ => Touch::Changed(match own {
                    Some(own) => of_note(own, file)?,
                    None => Vec::new(),
                }),
            };
            pairs.push(Pair {
                file: file.clone(),
                other: other.clone(),
                family: family_of(other)?,
                theirs: of_note(note, file)?,
                own,
            });
        }
    }
    pairs.retain(|pair| !pair.theirs.is_empty());
    Ok(pairs)
}

fn still_uncommitted<'a>(
    pairs: Vec<Pair>,
    notes: impl Iterator<Item = &'a Note> + Clone,
) -> anyhow::Result<Vec<Shared>> {
    let mut by_tree: BTreeMap<PathBuf, Vec<Pair>> = BTreeMap::new();
    for pair in pairs {
        let of_the_tree = by_tree.entry(pair.file.work_tree.clone()).or_default();
        of_the_tree.push(pair);
    }
    let mut shared = Vec::new();
    for (top, mut pairs) in by_tree {
        let first_change = pairs
            .iter()
            .flat_map(Pair::changes)
            .map(|change| change.version.at)
            .min();
        let tree = WorkTree::around(&top).filter(|tree| tree.folder() == top);
        let (Some(tree), Some(first_change)) = (tree, first_change) else {
            continue;
        };
        let files: BTreeSet<&Path> = pairs.iter().map(|pair| pair.file.path.as_path()).collect();
        let mut taken: BTreeMap<PathBuf, Taken> = BTreeMap::new();
        for file in uncommitted_among(&tree, &files, first_change)? {
            let versions: Vec<Version> = notes
                .clone()
                .flat_map(|note| note.changes_of(&top, &file.path))
                .flat_map(Changed::versions)
                .collect();
            let of_the_file = Taken::of(&tree, &file, &versions)?;
            taken.insert(file.path, of_the_file);
        }
        for pair in &mut pairs {
            let taken = taken.get(&pair.file.path);
            pair.keep_changes_that(|change| taken.is_some_and(|taken| !taken.has(&change.version)));
        }
        shared.extend(pairs.into_iter().filter_map(Pair::shared));
    }
    Ok(shared)
}

fn name_of(file: &File, here: Option<&WorkTree>) -> String {
    let is_here = here.is_some_and(|here| here.folder() == file.work_tree);
    let shown = if is_here {
        file.path.clone()
    } else {
        file.work_tree.join(&file.path)
    };
    shown.display().to_string()
}

#[cfg(test)]
mod tests {
    use wf::hook::App;

    use super::{File, Folder, Heard, Session, Shared, Telling, Timestamp, Touched};

    #[test]
    fn a_notice_whose_answer_would_come_too_late_waits_and_is_told_at_a_later_call_once() {
        let state = tempfile::tempdir().unwrap();
        let folder = Folder::of(state.path());
        let session = Session::new(App::ClaudeCode, "one");
        let shared = Shared {
            file: File {
                work_tree: "/repo".into(),
                path: "README.md".into(),
            },
            other: Session::new(App::ClaudeCode, "two"),
            family: String::from("two"),
            changed_at: Timestamp::UNIX_EPOCH,
            is_sure: true,
        };
        let told_with = |has_time: bool| {
            let telling = Telling {
                folder: &folder,
                session: &session,
                touched: &Touched::new(),
                waiting: &[],
                family_of: &|session| Ok(session.id.clone()),
                can_still_be_told: &|| has_time,
            };
            telling.news_among(vec![shared.clone()]).unwrap().len()
        };
        let waits = || {
            let heard = Heard::read(&folder, &session).unwrap();
            heard.has_some_waiting()
        };
        for _ in 0..2 {
            assert_eq!(told_with(false), 0);
            assert!(waits());
        }
        assert_eq!(told_with(true), 1);
        assert!(!waits());
        assert_eq!(told_with(true), 0);
    }
}
