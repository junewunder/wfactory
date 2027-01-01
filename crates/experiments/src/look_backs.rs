use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{AdoptionId, DefaultArm};

pub const LOOK_BACKS_DIRECTORY: &str = "look-backs";
pub const FEWEST_JUDGED_SESSIONS: usize = 20;
const RECORDED: &str = "recorded.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArmSessions {
    pub started: usize,
    pub judged: usize,
    pub matching: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LookedBack {
    NotActiveYet,
    TooFewSessions,
    Compared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LookBack {
    pub adoption: AdoptionId,
    pub default_arm: DefaultArm,
    pub friction: String,
    pub before: ArmSessions,
    pub after: ArmSessions,
    pub recorded_at: Timestamp,
}

#[derive(Debug, thiserror::Error)]
pub enum LookBackError {
    #[error(
        "{} does not hold the look backs recorded so far: correct it, or move it away to measure each adoption again: {why}", path.display()
    )]
    Unparsed {
        path: PathBuf,
        why: serde_json::Error,
    },
    #[error("cannot write the look backs as JSON: {0}")]
    Unwritten(serde_json::Error),
    #[error("cannot {doing} {}: {why}", path.display())]
    Io {
        doing: &'static str,
        path: PathBuf,
        why: std::io::Error,
    },
}

#[derive(Debug, Clone)]
pub struct LookBacks {
    directory: PathBuf,
}

impl ArmSessions {
    pub fn rate(&self) -> Option<f64> {
        (self.judged > 0).then_some(self.matching as f64 / self.judged as f64)
    }
}

impl LookedBack {
    pub fn at(before: &ArmSessions, after: &ArmSessions) -> LookedBack {
        if after.started == 0 {
            LookedBack::NotActiveYet
        } else if before.judged.min(after.judged) < FEWEST_JUDGED_SESSIONS {
            LookedBack::TooFewSessions
        } else {
            LookedBack::Compared
        }
    }
}

impl LookBack {
    pub fn answers(&self, adoption: AdoptionId, arm: &DefaultArm, friction: &str) -> bool {
        self.adoption == adoption && self.default_arm == *arm && self.friction == friction
    }
}

impl LookBacks {
    pub fn of_state_dir(state_dir: &Path) -> LookBacks {
        LookBacks {
            directory: state_dir.join(LOOK_BACKS_DIRECTORY),
        }
    }

    pub fn all(&self) -> Result<Vec<LookBack>, LookBackError> {
        let path = self.path();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(why) if why.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(why) => return Err(io("read", &path, why)),
        };
        serde_json::from_slice(&bytes).map_err(|why| LookBackError::Unparsed { path, why })
    }

    pub fn record_once(&self, new: &LookBack) -> Result<bool, LookBackError> {
        let folder = &self.directory;
        std::fs::create_dir_all(folder).map_err(|why| io("create", folder, why))?;
        let _held_until_written = File::open(folder)
            .and_then(|opened| opened.lock().map(|()| opened))
            .map_err(|why| io("lock", folder, why))?;
        let mut recorded = self.all()?;
        if recorded
            .iter()
            .any(|one| one.answers(new.adoption, &new.default_arm, &new.friction))
        {
            return Ok(false);
        }
        recorded.push(new.clone());
        self.write(&recorded)?;
        tracing::info!(
            name: "adoption.looked_back",
            adoption = %new.adoption,
            friction = new.friction,
            fingerprint_before = new.default_arm.fingerprint_before,
            fingerprint_after = new.default_arm.fingerprint_after,
            judged_before = new.before.judged,
            matching_before = new.before.matching,
            judged_after = new.after.judged,
            matching_after = new.after.matching,
            "adoption.looked_back"
        );
        Ok(true)
    }

    fn path(&self) -> PathBuf {
        self.directory.join(RECORDED)
    }

    fn write(&self, recorded: &[LookBack]) -> Result<(), LookBackError> {
        let folder = &self.directory;
        let mut text = serde_json::to_vec_pretty(recorded).map_err(LookBackError::Unwritten)?;
        text.push(b'\n');
        let mut file =
            tempfile::NamedTempFile::new_in(folder).map_err(|why| io("write in", folder, why))?;
        file.write_all(&text)
            .and_then(|()| file.as_file().sync_all())
            .map_err(|why| io("write in", folder, why))?;
        let path = self.path();
        file.persist(&path)
            .map_err(|failed| io("write", &path, failed.error))?;
        Ok(())
    }
}

fn io(doing: &'static str, path: &Path, why: std::io::Error) -> LookBackError {
    LookBackError::Io {
        doing,
        path: path.to_path_buf(),
        why,
    }
}
