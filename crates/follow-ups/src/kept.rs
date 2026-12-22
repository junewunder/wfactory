use std::collections::BTreeSet;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

use crate::transcript::FollowUp;

pub const FOLDER: &str = "follow-ups";
pub const RECORDS_FILE: &str = "records.jsonl";
const OWNER_ONLY_FOLDER: u32 = 0o700;
const OWNER_ONLY_FILE: u32 = 0o600;

#[derive(Deserialize)]
struct Identified {
    id: String,
}

pub struct Kept {
    path: PathBuf,
    ids: BTreeSet<String>,
    lines: Vec<u8>,
    _locked_folder: File,
}

impl Kept {
    pub fn open(state_dir: &Path) -> anyhow::Result<Kept> {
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
        let lines = match std::fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            read => read.with_context(|| format!("cannot read {}", path.display()))?,
        };
        let ids = lines
            .split_inclusive(|byte| *byte == b'\n')
            .enumerate()
            .map(|(at, line)| {
                serde_json::from_slice::<Identified>(line)
                    .map(|record| record.id)
                    .map_err(|_| {
                        anyhow::anyhow!(
                            "line {} of {} is not a follow-up record: remove the line, or move the file away, and collect again",
                            at + 1,
                            path.display()
                        )
                    })
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Kept {
            path,
            ids,
            lines,
            _locked_folder: locked_folder,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn add(&mut self, follow_up: &FollowUp) -> anyhow::Result<bool> {
        if !self.ids.insert(follow_up.id.clone()) {
            return Ok(false);
        }
        if self.lines.last().is_some_and(|last| *last != b'\n') {
            self.lines.push(b'\n');
        }
        serde_json::to_writer(&mut self.lines, follow_up)?;
        self.lines.push(b'\n');
        Ok(true)
    }

    pub fn write(&self) -> anyhow::Result<()> {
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
