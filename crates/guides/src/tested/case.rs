use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use jiff::SignedDuration;
use serde::Deserialize;

use crate::checkout::is_a_guides_file;

pub const CASE_FILE: &str = "case.toml";
pub const FILES: &str = "files";
const USUAL_LIMIT: SignedDuration = SignedDuration::from_mins(15);

pub struct Case {
    pub name: String,
    pub folder: PathBuf,
    pub files: Vec<PathBuf>,
    pub written: Written,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Written {
    pub prompt: String,
    pub check: Vec<String>,
    #[serde(default)]
    pub control: bool,
    #[serde(default = "usual_limit")]
    pub time_limit: SignedDuration,
}

fn usual_limit() -> SignedDuration {
    USUAL_LIMIT
}

pub fn beside(guide: &Path, top: &Path, seen_by_git: &[PathBuf]) -> anyhow::Result<Vec<Case>> {
    let cases = guide.with_extension("");
    seen_by_git
        .iter()
        .filter(|file| file.file_name().is_some_and(|name| name == CASE_FILE))
        .filter_map(|file| {
            let folder = file.parent()?;
            (folder.parent()? == cases).then_some(folder)
        })
        .map(|folder| {
            Case::read(top, folder, seen_by_git)
                .with_context(|| format!("the case {} cannot be tried", folder.display()))
        })
        .collect()
}

impl Case {
    fn read(top: &Path, folder: &Path, seen_by_git: &[PathBuf]) -> anyhow::Result<Case> {
        let written: Written =
            toml::from_str(&std::fs::read_to_string(top.join(folder).join(CASE_FILE))?)
                .with_context(|| format!("cannot read its {CASE_FILE}"))?;
        ensure!(
            !written.prompt.trim().is_empty(),
            "its prompt is empty: write the task a session is given"
        );
        ensure!(
            written.check.first().is_some_and(|word| !word.is_empty()),
            "its check is empty: write the command, a list of words, that exits 0 when the task was done right"
        );
        ensure!(
            written.time_limit > SignedDuration::ZERO,
            "its time_limit is not positive: write one such as \"15m\""
        );
        let within = folder.join(FILES);
        let files: Vec<PathBuf> = seen_by_git
            .iter()
            .filter_map(|file| Some(file.strip_prefix(&within).ok()?.to_path_buf()))
            .collect();
        let real_top = top.canonicalize()?;
        for file in &files {
            let shown = Path::new(FILES).join(file);
            ensure!(
                !is_a_guides_file(file),
                "{} is a guide, and its sessions may be given only the one it tests: take it out",
                shown.display()
            );
            let is_real = top
                .join(&within)
                .join(file)
                .canonicalize()
                .is_ok_and(|real| real == real_top.join(&within).join(file));
            ensure!(
                is_real,
                "{} is or goes through a symbolic link, which may lead out of the case: put the file itself there",
                shown.display()
            );
        }
        Ok(Case {
            name: folder
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            folder: folder.to_path_buf(),
            files,
            written,
        })
    }
}
