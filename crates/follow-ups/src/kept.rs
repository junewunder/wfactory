use std::collections::BTreeSet;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::Deserialize;
use wf::UnitId;

use crate::held::{HeldUnit, Holds};
use crate::transcript::FollowUp;

pub const FOLDER: &str = "follow-ups";
pub const RECORDS_FILE: &str = "records.jsonl";
const OWNER_ONLY_FOLDER: u32 = 0o700;
const OWNER_ONLY_FILE: u32 = 0o600;

#[derive(Deserialize)]
struct Identified {
    id: String,
    session: Option<String>,
    at: Option<Timestamp>,
    unit: Option<HeldUnit>,
}

fn read_records(
    path: &Path,
    mut read: impl FnMut(Identified, &[u8]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let cannot_read = || format!("cannot read {}", path.display());
    let file = match File::open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        opened => opened.with_context(cannot_read)?,
    };
    for (index, line) in BufReader::new(file).split(b'\n').enumerate() {
        let line = line.with_context(cannot_read)?;
        let record = serde_json::from_slice(&line).map_err(|_| {
            anyhow::anyhow!(
                "line {} of {} is not a follow-up record: remove the line, or move the file away, and collect again",
                index + 1,
                path.display()
            )
        })?;
        read(record, &line)?;
    }
    Ok(())
}

pub fn for_unit(
    state_dir: &Path,
    unit: UnitId,
) -> anyhow::Result<(Option<String>, Vec<Timestamp>)> {
    let path = state_dir.join(FOLDER).join(RECORDS_FILE);
    let mut title = None;
    let mut times = Vec::new();
    read_records(&path, |record, _| {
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
        let locked_folder = File::open(&folder)
            .and_then(|opened| opened.lock().map(|()| opened))
            .with_context(|| format!("cannot lock {}", folder.display()))?;
        let path = folder.join(RECORDS_FILE);
        let mut lines = Vec::new();
        let mut ids = BTreeSet::new();
        let mut changed = false;
        read_records(&path, |record, line| {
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
        if !self.changed {
            return Ok(());
        }
        let partial = self.path.with_extension("partial");
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(OWNER_ONLY_FILE)
            .open(&partial)
            .and_then(|mut file| {
                file.write_all(&self.lines)?;
                file.sync_all()
            })
            .and_then(|()| std::fs::rename(&partial, &self.path))
            .with_context(|| format!("cannot write {}", self.path.display()))
    }
}
