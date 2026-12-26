use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::Context;
use lane::Forgotten;
use serde::Serialize;
use wf::report::checkout::CheckoutFolders;

use crate::held::Holds;
use crate::kept::Kept;
use crate::transcript;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Collected {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout: Option<CheckoutFolders>,
    pub transcripts: usize,
    pub added: usize,
    pub kept: usize,
    pub unreadable_lines: usize,
    pub left_out_on_request: usize,
    pub records: PathBuf,
}

impl Collected {
    pub fn human(&self) -> String {
        let unreadable = match self.unreadable_lines {
            0 => String::new(),
            lines => format!("\nskipped {lines} transcript lines that could not be read"),
        };
        let left_out = match self.left_out_on_request {
            0 => String::new(),
            sessions => format!("\nleft out {sessions} sessions forgotten on request"),
        };
        let checkout = match &self.checkout {
            None => String::new(),
            Some(checkout) => format!("{}\n", checkout.human()),
        };
        format!(
            "{checkout}read {} transcripts and added {} follow-ups: {} now holds {}{unreadable}{left_out}",
            self.transcripts,
            self.added,
            self.records.display(),
            self.kept,
        )
    }
}

pub fn collect(folders: &[PathBuf], state_dir: &Path) -> anyhow::Result<Collected> {
    let mut files = BTreeSet::new();
    for folder in folders {
        for file in lane::transcript_files(folder)? {
            files.insert(file.canonicalize().unwrap_or(file));
        }
    }
    let holds = Holds::read(state_dir)?;
    let mut kept = Kept::open(state_dir, &holds)?;
    let forgotten = Forgotten::read(state_dir)?;
    let mut left_out = BTreeSet::new();
    let mut near = HashMap::new();
    let mut added = 0;
    let mut unreadable_lines = 0;
    for path in &files {
        let cannot_read = || format!("cannot read the transcript {}", path.display());
        let file = File::open(path).with_context(cannot_read)?;
        let read = transcript::read(BufReader::new(file)).with_context(cannot_read)?;
        unreadable_lines += read.unreadable_lines;
        let (on_request, wanted): (Vec<_>, Vec<_>) = read
            .follow_ups
            .into_iter()
            .partition(|follow_up| forgotten.has(&follow_up.session));
        left_out.extend(on_request.into_iter().map(|follow_up| follow_up.session));
        let new: Vec<_> = wanted
            .into_iter()
            .filter(|follow_up| !kept.has(follow_up))
            .collect();
        if new.is_empty() {
            continue;
        }
        let folders: Vec<&Path> = read
            .folders
            .iter()
            .map(PathBuf::as_path)
            .chain([state_dir])
            .collect();
        let secrets = near
            .entry(read.folders.clone())
            .or_insert_with(|| lane::secrets_near(folders));
        for mut follow_up in new {
            follow_up.hide(secrets);
            follow_up.unit = holds.at(&follow_up.session, follow_up.at).cloned();
            added += usize::from(kept.add(&follow_up)?);
        }
    }
    kept.write_if_changed()?;
    let collected = Collected {
        checkout: None,
        transcripts: files.len(),
        added,
        kept: kept.len(),
        unreadable_lines,
        left_out_on_request: left_out.len(),
        records: kept.path().to_path_buf(),
    };
    tracing::info!(
        name: "follow_ups.collected",
        transcripts = collected.transcripts,
        added = collected.added,
        kept = collected.kept,
        unreadable_lines = collected.unreadable_lines,
        left_out_on_request = collected.left_out_on_request,
        "follow_ups.collected"
    );
    Ok(collected)
}
