use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use sha2::{Digest, Sha256};

use super::{Planned, Written};

const FOLDER: &str = "before-install";
const THERE_WAS_NO_FILE: &str = "none";

#[derive(Debug, Clone)]
pub(crate) struct BeforeInstall {
    folder: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Former {
    Text(String),
    NoFile,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl BeforeInstall {
    pub(crate) fn kept_in(state_dir: &Path) -> BeforeInstall {
        BeforeInstall {
            folder: state_dir.join(FOLDER),
        }
    }

    fn records_of(&self, file: &Path) -> PathBuf {
        self.folder
            .join(digest(file.as_os_str().as_encoded_bytes()))
    }

    pub(super) fn keep(&self, top: &Path, planned: &Planned) -> anyhow::Result<()> {
        if planned.executable || planned.done == Written::Unchanged {
            return Ok(());
        }
        let records = self.records_of(planned.path.strip_prefix(top)?);
        let of_text = records.join(digest(planned.text.as_bytes()));
        let of_no_file = of_text.with_extension(THERE_WAS_NO_FILE);
        let (record, other, held) = match std::fs::read(&planned.path) {
            Ok(held) => (of_text, of_no_file, held),
            Err(error) if error.kind() == ErrorKind::NotFound => (of_no_file, of_text, Vec::new()),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("cannot read {}", planned.path.display()));
            }
        };
        let kept = || -> std::io::Result<()> {
            std::fs::create_dir_all(&records)?;
            let mut whole = tempfile::NamedTempFile::new_in(&records)?;
            whole.write_all(&held)?;
            whole.persist(&record)?;
            match std::fs::remove_file(&other) {
                Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        };
        kept().with_context(|| {
            format!(
                "cannot keep in {} how {} was before, which remove puts back",
                records.display(),
                planned.path.display()
            )
        })
    }

    pub(super) fn before_all_installs(&self, file: &Path, now: &str) -> Former {
        let records = self.records_of(file);
        let mut text = now.to_owned();
        let mut seen = Vec::new();
        loop {
            let at = digest(text.as_bytes());
            if seen.contains(&at) {
                return Former::Text(text);
            }
            let record = records.join(&at);
            if record.with_extension(THERE_WAS_NO_FILE).exists() {
                return Former::NoFile;
            }
            match std::fs::read_to_string(&record) {
                Ok(former) => text = former,
                Err(_) => return Former::Text(text),
            }
            seen.push(at);
        }
    }

    pub(super) fn held_a_persons_text(
        &self,
        file: &Path,
        holds_wfs_lines: impl Fn(&str) -> bool,
    ) -> bool {
        let records: Vec<PathBuf> = std::fs::read_dir(self.records_of(file))
            .into_iter()
            .flatten()
            .flatten()
            .map(|record| record.path())
            .collect();
        let was_made_by_wf = records.iter().any(|record| {
            record
                .extension()
                .is_some_and(|kind| kind == THERE_WAS_NO_FILE)
        });
        !was_made_by_wf
            && records.iter().any(|record| {
                std::fs::read_to_string(record).map_or(true, |former| !holds_wfs_lines(&former))
            })
    }
}
