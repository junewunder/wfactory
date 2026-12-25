use std::collections::BTreeMap;
use std::fs::{DirBuilder, File};
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::SessionIds;
use crate::github::write_github;

pub const FORGOTTEN_DIR: &str = "forgotten";
const SESSIONS_FILE: &str = "sessions.json";
const OWNER_ONLY_FOLDER: u32 = 0o700;

const FORGOTTEN_ON_REQUEST: &str =
    "it was forgotten on request with facts forget, so nothing more of it is kept";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forgotten {
    sessions: BTreeMap<String, Timestamp>,
}

impl Forgotten {
    pub fn read(state_dir: &Path) -> std::io::Result<Forgotten> {
        let path = state_dir.join(FORGOTTEN_DIR).join(SESSIONS_FILE);
        let named = |error: std::io::Error| {
            let what = format!(
                "cannot read the list of forgotten sessions in {}: {error}",
                path.display()
            );
            std::io::Error::new(error.kind(), what)
        };
        match std::fs::read(&path) {
            Ok(text) => serde_json::from_slice(&text).map_err(|error| named(error.into())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Forgotten::default()),
            Err(error) => Err(named(error)),
        }
    }

    pub fn since(&self, session: &str) -> Option<Timestamp> {
        self.sessions.get(session).copied()
    }

    pub fn has(&self, session: &str) -> bool {
        self.sessions.contains_key(session)
    }

    pub fn sessions(&self) -> impl Iterator<Item = &str> {
        self.sessions.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
}

pub fn forgotten_on_request(state_dir: &Path, session: &str) -> Option<String> {
    match Forgotten::read(state_dir) {
        Ok(forgotten) => forgotten
            .has(session)
            .then(|| FORGOTTEN_ON_REQUEST.to_owned()),
        Err(error) => Some(error.to_string()),
    }
}

impl SessionIds {
    pub(crate) fn forgotten_on_request(&self, state_dir: &Path) -> Option<String> {
        [&self.session, &self.thread, &self.codex_thread]
            .into_iter()
            .flatten()
            .find_map(|id| forgotten_on_request(state_dir, id))
    }
}

pub struct Forgetting<'a> {
    state_dir: &'a Path,
    forgotten: Forgotten,
    _locked_folder: File,
}

impl<'a> Forgetting<'a> {
    pub fn begin(state_dir: &'a Path) -> std::io::Result<Forgetting<'a>> {
        let folder = state_dir.join(FORGOTTEN_DIR);
        DirBuilder::new()
            .recursive(true)
            .mode(OWNER_ONLY_FOLDER)
            .create(&folder)?;
        let locked_folder = File::open(&folder)?;
        locked_folder.lock()?;
        Ok(Forgetting {
            state_dir,
            forgotten: Forgotten::read(state_dir)?,
            _locked_folder: locked_folder,
        })
    }

    pub fn forgotten(&self) -> &Forgotten {
        &self.forgotten
    }

    pub fn forget<'s>(
        &mut self,
        sessions: impl IntoIterator<Item = &'s str>,
        now: Timestamp,
    ) -> std::io::Result<()> {
        let new: Vec<&str> = sessions
            .into_iter()
            .filter(|session| !self.forgotten.has(session))
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        let mut forgotten = self.forgotten.clone();
        forgotten
            .sessions
            .extend(new.iter().map(|session| ((*session).to_owned(), now)));
        let path = self.state_dir.join(FORGOTTEN_DIR).join(SESSIONS_FILE);
        write_github(&path, &forgotten)?;
        self.forgotten = forgotten;
        for session in new {
            tracing::debug!(name: "session.forgotten", session, "session.forgotten");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::{FORGOTTEN_DIR, Forgetting, Forgotten, SESSIONS_FILE, forgotten_on_request};

    #[test]
    fn a_forgotten_session_stays_forgotten_since_the_first_time() {
        let state = tempfile::tempdir().unwrap();
        assert!(Forgotten::read(state.path()).unwrap().is_empty());
        let second = |second| Timestamp::from_second(second).unwrap();
        for at in [1, 2] {
            let mut forgetting = Forgetting::begin(state.path()).unwrap();
            forgetting.forget(["a"], second(at)).unwrap();
        }
        let forgotten = Forgotten::read(state.path()).unwrap();
        assert_eq!(forgotten.since("a"), Some(second(1)));
        assert_eq!(forgotten.since("b"), None);
        assert_eq!(forgotten.len(), 1);
    }

    #[test]
    fn a_list_that_cannot_be_read_lets_nothing_be_kept() {
        let state = tempfile::tempdir().unwrap();
        assert_eq!(forgotten_on_request(state.path(), "a"), None);
        std::fs::create_dir(state.path().join(FORGOTTEN_DIR)).unwrap();
        std::fs::write(state.path().join(FORGOTTEN_DIR).join(SESSIONS_FILE), "{").unwrap();
        let why = forgotten_on_request(state.path(), "a").unwrap();
        assert!(why.contains(SESSIONS_FILE), "{why}");
    }
}
