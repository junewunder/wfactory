use std::collections::BTreeMap;
use std::path::Path;

use facts::{Goes, Held, Place};
use jiff::Timestamp;

use crate::calls::Calls;
use crate::kept::{DIR, Folder};
use crate::note::{Notes, Session};

pub const CHANGED_FILES: Place = Place {
    name: "changed-files",
    path: DIR,
    holds: "the paths of the files each session changed and read, when, a SHA-256 of what it changed, which stashes and commits its calls made, and after which of its calls the work tree was looked at; a change no call was running for is in no note, and one a detached process made later counts for the session whose call ran then",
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
    for call in Calls::under_way(&folder)? {
        let bytes = serde_json::to_vec(&call)?.len() as u64;
        let began = Timestamp::from_nanosecond(call.began.into())?;
        let held = found.entry(call.session.clone()).or_insert_with(|| Held {
            sessions: vec![call.session.id],
            unit: None,
            first: None,
            last: None,
            bytes: 0,
            shared_bytes: BTreeMap::new(),
            whole_file: None,
        });
        held.bytes += bytes;
        held.first = held.first.into_iter().chain([began]).min();
        held.last = held.last.max(Some(began));
    }
    Ok(found)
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
