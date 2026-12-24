use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use serde::de::DeserializeOwned;

const LOCK: &str = "lock";
pub const KEPT_UNCHANGED_FOR: SignedDuration = SignedDuration::from_hours(30 * 24);

pub struct KeptForSession {
    pub dir: PathBuf,
    pub file: PathBuf,
}

impl KeptForSession {
    pub fn in_folder(state_dir: &Path, folder: &str, session: &str) -> KeptForSession {
        let dir = state_dir.join(folder);
        KeptForSession {
            file: dir.join(file_name(session)),
            dir,
        }
    }

    pub fn lock(&self) -> anyhow::Result<File> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("cannot create {}", self.dir.display()))?;
        let path = self.dir.join(LOCK);
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("cannot open {}", path.display()))?;
        lock.lock()
            .with_context(|| format!("cannot lock {}", path.display()))?;
        Ok(lock)
    }

    pub fn read<T: Default + DeserializeOwned>(&self) -> anyhow::Result<T> {
        match std::fs::read(&self.file) {
            Ok(text) => serde_json::from_slice(&text)
                .with_context(|| format!("cannot read {}", self.file.display())),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                Ok(T::default())
            }
            Err(error) => {
                Err(error).with_context(|| format!("cannot read {}", self.file.display()))
            }
        }
    }

    pub fn write(&self, kept: &impl Serialize, now: Timestamp) -> anyhow::Result<()> {
        self.forget_old_sessions(now);
        let partial = tempfile::NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer(&partial, kept)?;
        partial
            .persist(&self.file)
            .with_context(|| format!("cannot write {}", self.file.display()))?;
        Ok(())
    }

    pub fn remove(&self, now: Timestamp) -> anyhow::Result<()> {
        self.forget_old_sessions(now);
        std::fs::remove_file(&self.file)
            .with_context(|| format!("cannot remove {}", self.file.display()))
    }

    fn forget_old_sessions(&self, now: Timestamp) {
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for file in files.flatten() {
            let changed = file
                .metadata()
                .and_then(|found| found.modified())
                .ok()
                .and_then(|at| Timestamp::try_from(at).ok());
            let is_old = changed.is_some_and(|at| now.duration_since(at) > KEPT_UNCHANGED_FOR);
            if is_old && file.file_name() != LOCK {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

fn file_name(session: &str) -> String {
    let mut name = String::new();
    for byte in session.bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'-' {
            name.push(char::from(byte));
        } else {
            name.push_str(&format!("%{byte:02x}"));
        }
    }
    name.push_str(".json");
    name
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_session_id_cannot_name_a_file_elsewhere() {
        assert_eq!(super::file_name("0199-ab"), "0199-ab.json");
        assert_eq!(super::file_name("../é"), "%2e%2e%2f%c3%a9.json");
    }
}
