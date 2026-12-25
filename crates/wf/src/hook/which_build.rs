use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use store::{NotOpened, OpenedBy};

use super::kept::KeptForSession;
use crate::commands::DATABASE_FILE;
use crate::opened::WAITS_FOR_THE_STORE;

pub const MAY_PASS_ENV: &str = "WF_HOOK_MAY_PASS";
pub const PASSES_EXIT: u8 = 76;
const DIR: &str = "hook-builds";
const ASKED_AGAIN_AFTER: SignedDuration = SignedDuration::from_mins(1);

pub enum Hands {
    Over,
    Here(Option<NotOpened>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Opener {
    ThisBuild,
    TheRuns(PathBuf),
    Neither(NotOpened),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Builds {
    this: Seen,
    runs: Option<Seen>,
    database: (u64, u64),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Judged {
    last: Option<(Builds, Timestamp, Opener)>,
}

pub fn answers(state_dir: Option<&Path>, in_a_lane: bool) -> Hands {
    if in_a_lane {
        return Hands::Here(None);
    }
    let opener = crate::logging::state_dir(state_dir)
        .ok()
        .map_or(Opener::ThisBuild, |dir| opener_in(&dir, crate::now()));
    let not_opened = match opener {
        Opener::ThisBuild => return Hands::Here(None),
        Opener::TheRuns(copy) => {
            let failed = Command::new(&copy)
                .args(std::env::args_os().skip(1))
                .env_remove(MAY_PASS_ENV)
                .exec();
            crate::output::error(
                &anyhow::Error::new(failed).context(format!("cannot start {}", copy.display())),
            );
            None
        }
        Opener::Neither(not_opened) => Some(not_opened),
    };
    if std::env::var_os(MAY_PASS_ENV).is_some() {
        return Hands::Over;
    }
    Hands::Here(not_opened)
}

pub fn ask_again(state_dir: &Path) {
    let _ = std::fs::remove_dir_all(state_dir.join(DIR));
}

fn opener_in(state_dir: &Path, now: Timestamp) -> Opener {
    let Some(builds) = Builds::now(state_dir) else {
        return Opener::ThisBuild;
    };
    let name = format!("{}-{}", builds.this.device, builds.this.inode);
    let kept = KeptForSession::in_folder(state_dir, DIR, &name);
    let judged: Judged = kept.read().unwrap_or_default();
    if let Some((of, at, opener)) = judged.last
        && of == builds
        && is_fresh(at, now)
        && opener.is_there()
    {
        return opener;
    }
    let Ok(opener) = os::busy_for_at_most(WAITS_FOR_THE_STORE, || judge(state_dir)) else {
        return Opener::ThisBuild;
    };
    let last = Some((builds, now, opener.clone()));
    let _ = kept
        .lock()
        .and_then(|_locked| kept.write(&Judged { last }, now));
    opener
}

fn is_fresh(at: Timestamp, now: Timestamp) -> bool {
    let age = now.duration_since(at);
    age >= SignedDuration::ZERO && age < ASKED_AGAIN_AFTER
}

fn judge(state_dir: &Path) -> Result<Opener, store::Error> {
    Ok(match store::opened_by(&state_dir.join(DATABASE_FILE))? {
        OpenedBy::ThisBuild => Opener::ThisBuild,
        OpenedBy::Neither(not_opened) => Opener::Neither(not_opened),
        OpenedBy::TheRunsBuild(of) => match crate::run_image::kept(state_dir, &of.build) {
            Ok(copy) => Opener::TheRuns(copy),
            Err(_) => Opener::Neither(NotOpened {
                found: of.store_schema,
                open_run: Some(of.run),
            }),
        },
    })
}

impl Opener {
    fn is_there(&self) -> bool {
        match self {
            Opener::TheRuns(copy) => copy.exists(),
            Opener::ThisBuild | Opener::Neither(_) => true,
        }
    }
}

impl Seen {
    fn at(path: &Path) -> Option<Seen> {
        let found = std::fs::metadata(path).ok()?;
        Some(Seen {
            device: found.dev(),
            inode: found.ino(),
            changed: (found.mtime(), found.mtime_nsec()),
        })
    }
}

impl Builds {
    fn now(state_dir: &Path) -> Option<Builds> {
        let database = Seen::at(&state_dir.join(DATABASE_FILE))?;
        Some(Builds {
            this: Seen::at(&os::executable().ok()?)?,
            runs: Seen::at(&state_dir.join("run")),
            database: (database.device, database.inode),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::{SignedDuration, Timestamp};

    use super::{ASKED_AGAIN_AFTER, Opener, opener_in};
    use crate::commands::{DATABASE_FILE, open_store};

    fn moves_to(state_dir: &Path, version: i64) {
        rusqlite::Connection::open(state_dir.join(DATABASE_FILE))
            .unwrap()
            .pragma_update(None, "user_version", version)
            .unwrap();
    }

    fn opens_here(state_dir: &Path, now: Timestamp) -> bool {
        opener_in(state_dir, now) == Opener::ThisBuild
    }

    #[test]
    fn which_build_opens_the_state_is_asked_once_until_a_build_changes_or_a_minute_is_over() {
        let dir = tempfile::tempdir().unwrap();
        let (state, now) = (dir.path(), crate::now());
        assert!(opens_here(state, now));
        assert!(!state.join(super::DIR).exists());
        open_store(state, now).unwrap();
        assert!(opens_here(state, now));
        moves_to(state, store::SCHEMA_VERSION + 1);
        let within = now + ASKED_AGAIN_AFTER - SignedDuration::from_secs(1);
        assert!(opens_here(state, within), "it asked again for every call");
        assert!(!opens_here(state, now + ASKED_AGAIN_AFTER));

        moves_to(state, store::SCHEMA_VERSION);
        let later = now + ASKED_AGAIN_AFTER;
        assert!(!opens_here(state, later));
        std::fs::create_dir(state.join("run")).unwrap();
        assert!(opens_here(state, later), "a run's new build was not seen");

        moves_to(state, store::SCHEMA_VERSION + 1);
        super::ask_again(state);
        assert!(!opens_here(state, later));
    }
}
