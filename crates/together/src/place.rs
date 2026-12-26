use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::Path;

use facts::{Goes, Held, Place};
use jiff::Timestamp;

use crate::calls::Calls;
use crate::kept::{DIR, Folder};
use crate::known::KnownFiles;
use crate::look::{AtStart, STARTS};
use crate::move_out::Move;
use crate::note::{Notes, Session};
use crate::shared::{Heard, SHARED};

pub const CHANGED_FILES: Place = Place {
    name: "changed-files",
    path: DIR,
    holds: "paths already uncommitted or ignored in folders with new files at the start, the paths of the files each session changed and read, when, a SHA-256 of what it changed and, where it is told of changes made elsewhere, of what it read, which stashes and commits its calls made, with the files of each commit, which commit it replaced and which sessions had changed files it holds, and after which of its calls the work tree was looked at, and of which files it was told that another session changed them too; a change no call was running for is in no note, and one a detached process made later counts for the session whose call ran then; and which files of a session were moved to a work tree of their own, until it is told where",
    typed_by_a_person: false,
    count,
    remove,
};

fn by_session(state_dir: &Path) -> anyhow::Result<BTreeMap<Session, Held>> {
    let folder = Folder::of(state_dir);
    let mut found = BTreeMap::new();
    for note in Notes::in_state(state_dir).all()? {
        let path = folder.path(&note.session.file());
        let sessions = vec![note.session.id.clone()];
        if let Some(held) = Held::of_file(&path, sessions, None)? {
            found.insert(note.session, held);
        }
    }
    for (session, bytes) in Move::bytes_by_session(&folder)? {
        let held = found
            .entry(session.clone())
            .or_insert_with(|| nothing_yet_of(&session));
        held.bytes += bytes;
    }
    let known = KnownFiles::sessions(&folder)?
        .into_iter()
        .map(|session| (KnownFiles::file_of(&session), session));
    let heard = Heard::all(&folder)?
        .into_iter()
        .map(|heard| (heard.session.file_in(SHARED), heard.session));
    let starts = folder
        .read_all::<AtStart>(STARTS)?
        .into_iter()
        .map(|start| (start.session.file_in(STARTS), start.session));
    for (file, session) in known.chain(heard).chain(starts) {
        let path = folder.path(&file);
        let sessions = vec![session.id.clone()];
        let Some(held) = Held::of_file(&path, sessions, None)? else {
            continue;
        };
        match found.entry(session) {
            Entry::Vacant(none) => {
                none.insert(held);
            }
            Entry::Occupied(mut note) => {
                let note = note.get_mut();
                note.bytes += held.bytes;
                note.first = note.first.into_iter().chain(held.first).min();
                note.last = note.last.max(held.last);
                note.whole_file = None;
            }
        }
    }
    for call in Calls::under_way(&folder)? {
        let bytes = serde_json::to_vec(&call)?.len() as u64;
        let began = Timestamp::from_nanosecond(call.began.into())?;
        let held = found
            .entry(call.session.clone())
            .or_insert_with(|| nothing_yet_of(&call.session));
        held.bytes += bytes;
        held.first = held.first.into_iter().chain([began]).min();
        held.last = held.last.max(Some(began));
    }
    Ok(found)
}

fn nothing_yet_of(session: &Session) -> Held {
    Held {
        sessions: vec![session.id.clone()],
        unit: None,
        first: None,
        last: None,
        bytes: 0,
        shared_bytes: BTreeMap::new(),
        whole_file: None,
    }
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    Ok(by_session(state_dir)?.into_values().collect())
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    let notes = Notes::in_state(state_dir);
    for (session, held) in by_session(state_dir)? {
        if goes(&held) {
            notes.forget(&session)?;
        }
    }
    Ok(())
}
