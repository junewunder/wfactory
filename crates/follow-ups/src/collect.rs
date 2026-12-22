use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;

use crate::kept::Kept;
use crate::transcript;

const EXTENSION: &str = "jsonl";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Collected {
    pub transcripts: usize,
    pub added: usize,
    pub kept: usize,
    pub unreadable_lines: usize,
    pub records: PathBuf,
}

impl Collected {
    pub fn human(&self) -> String {
        let unreadable = match self.unreadable_lines {
            0 => String::new(),
            lines => format!("\nskipped {lines} transcript lines that could not be read"),
        };
        format!(
            "read {} transcripts and added {} follow-ups: {} now holds {}{unreadable}",
            self.transcripts,
            self.added,
            self.records.display(),
            self.kept,
        )
    }
}

pub fn collect(transcripts: &Path, state_dir: &Path) -> anyhow::Result<Collected> {
    let files = transcript_files(transcripts)?;
    anyhow::ensure!(
        !files.is_empty(),
        "no .{EXTENSION} transcript is under {}: name a folder under ~/.claude/projects",
        transcripts.display()
    );
    let mut kept = Kept::open(state_dir)?;
    let mut added = 0;
    let mut unreadable_lines = 0;
    for path in &files {
        let cannot_read = || format!("cannot read the transcript {}", path.display());
        let file = File::open(path).with_context(cannot_read)?;
        let read = transcript::read(BufReader::new(file)).with_context(cannot_read)?;
        unreadable_lines += read.unreadable_lines;
        for follow_up in &read.follow_ups {
            added += usize::from(kept.add(follow_up)?);
        }
    }
    if added > 0 {
        kept.write()?;
    }
    let collected = Collected {
        transcripts: files.len(),
        added,
        kept: kept.len(),
        unreadable_lines,
        records: kept.path().to_path_buf(),
    };
    tracing::info!(
        name: "follow_ups.collected",
        transcripts = collected.transcripts,
        added = collected.added,
        kept = collected.kept,
        unreadable_lines = collected.unreadable_lines,
        "follow_ups.collected"
    );
    Ok(collected)
}

fn transcript_files(top: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut folders = vec![top.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let cannot_list = || format!("cannot list the transcripts in {}", folder.display());
        for entry in std::fs::read_dir(&folder).with_context(cannot_list)? {
            let entry = entry.with_context(cannot_list)?;
            let path = entry.path();
            let kind = entry.file_type().with_context(cannot_list)?;
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|found| found == EXTENSION) {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}
