use std::collections::{BTreeMap, BTreeSet};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::Context;
use facts::{Goes, Held, Place};
use jiff::Timestamp;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use wf::UnitId;

use crate::held::{HeldUnit, Holds};
use crate::transcript::FollowUp;

pub const FOLDER: &str = "follow-ups";
pub const RECORDS_FILE: &str = "records.jsonl";
pub const LABELS_FILE: &str = "labels.jsonl";
const PARTIAL: &str = "partial";
const OWNER_ONLY_FOLDER: u32 = 0o700;
const OWNER_ONLY_FILE: u32 = 0o600;

pub const FOLLOW_UPS: Place = Place {
    name: "follow-ups",
    path: FOLDER,
    holds: "messages typed after a session's first tool call, with the calls just before each and the label it was given",
    typed_by_a_person: true,
    count,
    remove,
};

#[derive(Deserialize)]
struct Identified {
    id: String,
    session: Option<String>,
    at: Option<Timestamp>,
    unit: Option<HeldUnit>,
}

fn read_lines<T: DeserializeOwned>(
    path: &Path,
    if_broken: &str,
    mut read: impl FnMut(T, &[u8]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let cannot_read = || format!("cannot read {}", path.display());
    let file = match File::open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        opened => opened.with_context(cannot_read)?,
    };
    for (index, line) in BufReader::new(file).split(b'\n').enumerate() {
        let line = line.with_context(cannot_read)?;
        let record = serde_json::from_slice(&line)
            .map_err(|_| anyhow::anyhow!("line {} of {} {if_broken}", index + 1, path.display()))?;
        read(record, &line)?;
    }
    Ok(())
}

pub fn read_records<T: DeserializeOwned>(
    path: &Path,
    read: impl FnMut(T, &[u8]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    read_lines(
        path,
        "is not a follow-up record: remove the line, or move the file away, and collect again",
        read,
    )
}

pub fn read_labels<T: DeserializeOwned>(
    path: &Path,
    read: impl FnMut(T, &[u8]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    read_lines(
        path,
        "is not a label, or its rule holds a path or an address: remove the line and label that follow-up again",
        read,
    )
}

pub fn for_unit(
    state_dir: &Path,
    unit: UnitId,
) -> anyhow::Result<(Option<String>, Vec<Timestamp>)> {
    let path = state_dir.join(FOLDER).join(RECORDS_FILE);
    let mut title = None;
    let mut times = Vec::new();
    read_records(&path, |record: Identified, _| {
        if let Some(held) = record.unit
            && held.id == unit
            && let Some(at) = record.at
        {
            title.get_or_insert(held.title);
            times.push(at);
        }
        Ok(())
    })?;
    times.sort_unstable();
    Ok((title, times))
}

fn by_session(folder: &Path) -> anyhow::Result<BTreeMap<Option<String>, Held>> {
    let mut sessions: BTreeMap<Option<String>, Held> = BTreeMap::new();
    let mut add = |record: Identified, line: &[u8]| {
        let held = sessions
            .entry(record.session.clone())
            .or_insert_with(|| Held {
                sessions: record.session.into_iter().collect(),
                unit: None,
                first: None,
                last: None,
                bytes: 0,
                shared_bytes: BTreeMap::new(),
                whole_file: None,
            });
        held.first = held.first.into_iter().chain(record.at).min();
        held.last = held.last.max(record.at);
        held.bytes += line.len() as u64 + 1;
        Ok(())
    };
    read_records(&folder.join(RECORDS_FILE), &mut add)?;
    read_labels(&folder.join(LABELS_FILE), &mut add)?;
    Ok(sessions)
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    Ok(by_session(&state_dir.join(FOLDER))?.into_values().collect())
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    let folder = state_dir.join(FOLDER);
    if !folder.try_exists()? {
        return Ok(());
    }
    let _locked_folder = lock(&folder)?;
    let files = [LABELS_FILE, RECORDS_FILE].map(|file| folder.join(file));
    for path in &files {
        remove_if_there(&path.with_extension(PARTIAL))?;
    }
    let going: BTreeSet<Option<String>> = by_session(&folder)?
        .into_iter()
        .filter(|(_, held)| goes(held))
        .map(|(session, _)| session)
        .collect();
    let [labels, records] = &files;
    let mut stays = Staying::of(&going);
    read_labels(labels, |label, line| stays.look_at(&label, line))?;
    stays.write(labels)?;
    let mut stays = Staying::of(&going);
    read_records(records, |record, line| stays.look_at(&record, line))?;
    stays.write(records)
}

struct Staying<'a> {
    going: &'a BTreeSet<Option<String>>,
    lines: Vec<u8>,
    left_some_out: bool,
}

impl Staying<'_> {
    fn of(going: &BTreeSet<Option<String>>) -> Staying<'_> {
        Staying {
            going,
            lines: Vec::new(),
            left_some_out: false,
        }
    }

    fn look_at(&mut self, record: &Identified, line: &[u8]) -> anyhow::Result<()> {
        if self.going.contains(&record.session) {
            self.left_some_out = true;
        } else {
            self.lines.extend_from_slice(line);
            self.lines.push(b'\n');
        }
        Ok(())
    }

    fn write(&self, path: &Path) -> anyhow::Result<()> {
        if !self.left_some_out {
            Ok(())
        } else if self.lines.is_empty() {
            remove_if_there(path)
        } else {
            write(path, &self.lines)
        }
    }
}

fn remove_if_there(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(error).with_context(|| format!("cannot remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

pub fn lock(folder: &Path) -> anyhow::Result<File> {
    File::open(folder)
        .and_then(|opened| opened.lock().map(|()| opened))
        .with_context(|| format!("cannot lock {}", folder.display()))
}

pub fn write(path: &Path, lines: &[u8]) -> anyhow::Result<()> {
    let partial = path.with_extension(PARTIAL);
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(OWNER_ONLY_FILE)
        .open(&partial)
        .and_then(|mut file| {
            file.write_all(lines)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&partial, path))
        .with_context(|| format!("cannot write {}", path.display()))
}

pub struct Kept {
    path: PathBuf,
    ids: BTreeSet<String>,
    lines: Vec<u8>,
    changed: bool,
    _locked_folder: File,
}

impl Kept {
    pub fn open(state_dir: &Path, holds: &Holds) -> anyhow::Result<Kept> {
        let folder = state_dir.join(FOLDER);
        DirBuilder::new()
            .recursive(true)
            .mode(OWNER_ONLY_FOLDER)
            .create(&folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        let locked_folder = lock(&folder)?;
        let path = folder.join(RECORDS_FILE);
        let mut lines = Vec::new();
        let mut ids = BTreeSet::new();
        let mut changed = false;
        read_records(&path, |record: Identified, line| {
            ids.insert(record.id);
            if record.unit.is_none()
                && let (Some(session), Some(at)) = (record.session, record.at)
                && let Some(unit) = holds.at(&session, at)
            {
                let mut saved: serde_json::Value = serde_json::from_slice(line)?;
                saved["unit"] = serde_json::to_value(unit)?;
                serde_json::to_writer(&mut lines, &saved)?;
                changed = true;
            } else {
                lines.extend_from_slice(line);
            }
            lines.push(b'\n');
            Ok(())
        })?;
        Ok(Kept {
            path,
            ids,
            lines,
            changed,
            _locked_folder: locked_folder,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn has(&self, follow_up: &FollowUp) -> bool {
        self.ids.contains(&follow_up.id)
    }

    pub fn add(&mut self, follow_up: &FollowUp) -> anyhow::Result<bool> {
        if !self.ids.insert(follow_up.id.clone()) {
            return Ok(false);
        }
        serde_json::to_writer(&mut self.lines, follow_up)?;
        self.lines.push(b'\n');
        self.changed = true;
        Ok(true)
    }

    pub fn write_if_changed(&self) -> anyhow::Result<()> {
        if self.changed {
            write(&self.path, &self.lines)
        } else {
            Ok(())
        }
    }
}
