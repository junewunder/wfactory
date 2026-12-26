use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use lane::Git;
use os::{Apart, JobName};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::hand::DefaultBranch;

pub const FETCH_BRANCH: &str = "fetch-branch";
pub const SHORTEST_INTERVAL: SignedDuration = SignedDuration::from_mins(1);
const LONGEST_FETCH: Duration = Duration::from_mins(2);
const LEFT_TO_SAY_WHY: Duration = Duration::from_secs(10);
const FOLDER: &str = "wf-fetch";
const FETCHING: &str = "fetching";
const ASKING: &str = "asking";
const ASKED: &str = "asked.json";
const FETCHED: &str = "fetched.json";
const PASSED_ON: [&str; 7] = [
    "HOME",
    "PATH",
    "SSH_AUTH_SOCK",
    "XDG_CONFIG_HOME",
    "GIT_CONFIG_GLOBAL",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
];
const ASKS_NOBODY: [(&str, &str); 3] = [
    ("GIT_ASKPASS", ""),
    ("SSH_ASKPASS_REQUIRE", "never"),
    ("GCM_INTERACTIVE", "never"),
];
const CHANGES_ONLY_THE_REF_IT_NAMES: [&str; 11] = [
    "-c",
    "credential.interactive=false",
    "fetch",
    "--quiet",
    "--no-tags",
    "--no-prune",
    "--no-recurse-submodules",
    "--no-write-fetch-head",
    "--no-auto-maintenance",
    "--refmap=",
    "--",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Asked {
    at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fetched {
    pub tip: String,
    pub at: Timestamp,
}

#[derive(Debug, Clone)]
pub struct Fetches {
    of_the_repository: PathBuf,
    of_the_branch: PathBuf,
    branch: DefaultBranch,
}

impl Fetches {
    pub fn in_repository(repository: &Path, branch: &DefaultBranch) -> Fetches {
        let of_the_repository = repository.join(FOLDER);
        let named = format!("{}/{}", branch.remote, branch.name);
        Fetches {
            of_the_branch: of_the_repository.join(named.replace('%', "%25").replace('/', "%2f")),
            of_the_repository,
            branch: branch.clone(),
        }
    }

    pub fn last(&self) -> Option<Fetched> {
        read(&self.of_the_branch.join(FETCHED))
    }

    pub fn is_due(&self, every: SignedDuration, now: Timestamp) -> bool {
        read(&self.of_the_branch.join(ASKED)).is_none_or(|Asked { at }| {
            let age = now.duration_since(at);
            age >= every || age < SignedDuration::ZERO
        })
    }

    pub fn ask(
        &self,
        state_dir: &Path,
        checkout: &Path,
        every: SignedDuration,
        now: Timestamp,
        limit: Duration,
    ) -> anyhow::Result<()> {
        let Some(_asking) = lock(&self.of_the_branch, ASKING)? else {
            return Ok(());
        };
        if !self.is_due(every, now) {
            return Ok(());
        }
        write(&self.of_the_branch, ASKED, &Asked { at: now })?;
        fetches_apart(state_dir, checkout, now)?.start(limit)?;
        Ok(())
    }

    pub fn fetch(
        &self,
        checkout: &Path,
        clock: &dyn Fn() -> Timestamp,
    ) -> anyhow::Result<Option<Fetched>> {
        let Some(_fetching) = lock(&self.of_the_repository, FETCHING)? else {
            return Ok(None);
        };
        let git = Git::limited_to(LONGEST_FETCH);
        let tracking = self.branch.tracking();
        let refspec = format!("+refs/heads/{}:{tracking}", self.branch.name);
        let args = [
            &CHANGES_ONLY_THE_REF_IT_NAMES[..],
            &[&self.branch.remote, &refspec],
        ]
        .concat();
        let ran = git.ran_with(checkout, &args, &ASKS_NOBODY)?;
        if ran.code != Some(0) {
            anyhow::bail!(
                "git could not fetch {} from {}: {}",
                self.branch.name,
                self.branch.remote,
                ran.stderr.trim()
            );
        }
        let fetched = Fetched {
            tip: git.run(checkout, &["rev-parse", "--verify", &tracking])?,
            at: clock(),
        };
        write(&self.of_the_branch, FETCHED, &fetched)?;
        Ok(Some(fetched))
    }
}

fn fetches_apart(state_dir: &Path, checkout: &Path, now: Timestamp) -> anyhow::Result<Apart> {
    let words = |path: &Path| path.to_string_lossy().into_owned();
    Ok(Apart {
        name: JobName::new(format!("{FETCH_BRANCH}-{}", now.as_microsecond()))?,
        command: vec![
            words(&os::executable()?),
            String::from("--quiet"),
            String::from("--state-dir"),
            words(&std::path::absolute(state_dir)?),
            FETCH_BRANCH.to_owned(),
        ],
        dir: checkout.to_path_buf(),
        env: PASSED_ON
            .into_iter()
            .filter_map(|key| Some((key.to_owned(), std::env::var(key).ok()?)))
            .collect(),
        passed_by_name: Vec::new(),
        time_limit: LONGEST_FETCH + LEFT_TO_SAY_WHY,
    })
}

fn lock(folder: &Path, name: &str) -> anyhow::Result<Option<File>> {
    std::fs::create_dir_all(folder)
        .with_context(|| format!("cannot create {}", folder.display()))?;
    let path = folder.join(name);
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("cannot lock {}", path.display()))
        }
    }
}

fn read<T: DeserializeOwned>(file: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

fn write(folder: &Path, name: &str, kept: &impl Serialize) -> anyhow::Result<()> {
    std::fs::create_dir_all(folder)
        .with_context(|| format!("cannot create {}", folder.display()))?;
    let partial = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&partial, kept)?;
    let file = folder.join(name);
    partial
        .persist(&file)
        .with_context(|| format!("cannot write {}", file.display()))?;
    Ok(())
}
