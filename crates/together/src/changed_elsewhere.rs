use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use wf::Hand;
use wf::hook::{Answer, Event, Handler, Moment, StateDir};

use crate::calls::Calls;
use crate::cause::{Cause, Judge, Judged};
use crate::command::{self, WhenRead};
use crate::kept::{Folder, Locked};
use crate::known::{Differs, Here, KnownFiles, Settled};
use crate::look::SeenAfterACall;
use crate::note::{Content, Note, Notes, Session, Whose};
use crate::own_call::OwnCall;
use crate::words::{ChangedFile, message};
use crate::{is_of_a_lane, look_once_after_this_call, may_change_files};

pub const NAME: &str = "changed-elsewhere";
pub const HANDLER: Handler = Handler::WithoutStore(tell);

pub fn is_concerned_by(event: &Event, state_dir: &StateDir) -> bool {
    let Moment::AfterTool { call, ended } = &event.moment else {
        return false;
    };
    if is_of_a_lane(event) {
        return false;
    }
    let may_have_changed = || -> anyhow::Result<bool> {
        let folder = Folder::of(&state_dir.find()?);
        let known = KnownFiles::of(&folder, &Session::of(event))?;
        Ok(known.any_may_have_changed(event.subagent.as_deref()))
    };
    may_change_files(event.app, call)
        || !command::files_read(event, call, ended).is_empty()
        || may_have_changed().unwrap_or(true)
}

fn tell(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let Moment::AfterTool { call, ended } = &event.moment else {
        return Ok(Answer::Nothing);
    };
    if is_of_a_lane(event) {
        return Ok(Answer::Nothing);
    }
    let seen = look_once_after_this_call(event, hand)?;
    let read = command::files_read(event, call, ended);
    let folder = Folder::of(hand.state_dir());
    let changed = {
        let locked = folder.lock()?;
        if locked.keeps_nothing_of(&event.session) {
            return Ok(Answer::Nothing);
        }
        let state_dir = hand.state_dir().canonicalize()?;
        let mut here = Here::new(locked.time_files_get_now()?, &state_dir);
        changed_elsewhere(event, read, &seen, (&folder, &locked), &mut here)?
    };
    Ok(match message(&Session::of(event), &event.folder, changed) {
        Some(text) => Answer::ForAgent(text),
        None => Answer::Nothing,
    })
}

fn changed_elsewhere(
    event: &Event,
    read: BTreeMap<PathBuf, WhenRead>,
    seen: &SeenAfterACall,
    (folder, locked): (&Folder, &Locked<'_>),
    here: &mut Here<'_>,
) -> anyhow::Result<Vec<ChangedFile>> {
    let session = Session::of(event);
    let subagent = event.subagent.as_deref();
    let mut known = KnownFiles::of(folder, &session)?;
    let own_call = OwnCall::of(event, seen.began.clone());
    let mut read_at_the_end = BTreeSet::new();
    for (file, when) in read {
        let began = own_call
            .as_ref()
            .filter(|_| when != WhenRead::AtTheEnd)
            .and_then(|call| call.began_before_a_change_of(&file));
        match began {
            Some(began) => {
                let saw_the_move = when == WhenRead::BeforeMoreButAfterAMove;
                known.take_as_it_was_before(subagent, file, (began, saw_the_move), here)?;
            }
            None => {
                read_at_the_end.insert(file);
            }
        }
    }
    known.take(subagent, read_at_the_end, here)?;
    let differ = known.compare(subagent, here)?;
    let mut told = Vec::new();
    if !differ.is_empty() {
        let since = differ.iter().map(|differs| differs.known.at).min();
        let notes = Notes::in_folder(folder).written_since(since.unwrap_or_default())?;
        let calls = Calls::under_way(folder)?;
        let compared = differ.len();
        let mut judge = Judge::new((&session, own_call.as_ref()), &calls, &notes, &differ)?;
        let its_own_changes = changed_by(&session, Notes::in_folder(folder).of(&session)?);
        let mut settled: HashMap<PathBuf, (Settled, Differs)> = HashMap::new();
        for differs in differ {
            let file = differs.known.file.clone();
            let how = match judge.judge(&differs)? {
                Judged::ItsOwn | Judged::ToldAsASwitch => Settled::Silently,
                Judged::Elsewhere(cause) => {
                    told.push(ChangedFile {
                        is_also_its_own: its_own_changes.contains(&file),
                        is_gone: differs.content == Content::Deleted,
                        file: file.clone(),
                        cause,
                    });
                    Settled::ByTelling
                }
            };
            settled.insert(file, (how, differs));
        }
        known.settle(subagent, settled, here)?;
        tracing::info!(
            name: "together.compared",
            changed = compared,
            opened = here.budget.opened,
            told = told.len(),
            causes = told.iter().map(|file| &file.cause).collect::<BTreeSet<&Cause>>().len(),
            "together.compared"
        );
    }
    let edited = seen
        .changed
        .iter()
        .filter(|changed| changed.whose != Whose::PerhapsIts && changed.is_by(&session, &session))
        .map(|changed| {
            let file = changed.file();
            file.canonicalize().unwrap_or(file)
        })
        .chain(own_call.iter().flat_map(OwnCall::edited).cloned());
    let edited = edited.filter(|file| !file.is_dir()).collect();
    known.take(subagent, edited, here)?;
    known.write(locked)?;
    Ok(told)
}

fn changed_by(session: &Session, note: Option<Note>) -> BTreeSet<PathBuf> {
    note.into_iter()
        .flat_map(|note| note.changed)
        .filter(|changed| changed.is_by(session, session))
        .map(|changed| changed.file())
        .collect()
}
