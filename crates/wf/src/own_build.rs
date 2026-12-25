mod job;
mod keeps;
mod moves;
mod needed;

use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::{Ended, JobId, Jobs};
use machines::Machine;
use machines::own_build::{Event, State};
use os::Os;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use store::Store;

pub use job::{COMMAND, build_itself};
pub use keeps::Keeps;
pub use moves::Moves;

const DIR: &str = "own-build";
const RECORD: &str = "record.json";
const LOCK: &str = "lock";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepsCurrent {
    pub memory_needed: u64,
    pub time_limit: SignedDuration,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Attempt {
    commit: String,
    tag: String,
    job: JobId,
    output: PathBuf,
    ended: Option<EndedBadly>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EndedBadly {
    why: String,
    at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    bytes: u64,
    modified: Timestamp,
}

impl Stamp {
    fn of(file: &Path) -> Option<Stamp> {
        let found = file.metadata().ok().filter(std::fs::Metadata::is_file)?;
        Some(Stamp {
            bytes: found.len(),
            modified: Timestamp::try_from(found.modified().ok()?).ok()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    pub path: PathBuf,
    pub build: String,
    commit: String,
    stamp: Stamp,
}

impl Placed {
    fn still_lies_there(&self) -> bool {
        Stamp::of(&self.path).as_ref() == Some(&self.stamp)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    #[serde(serialize_with = "named", deserialize_with = "by_name")]
    state: State,
    attempt: Option<Attempt>,
    placed: Option<Placed>,
}

impl Default for Record {
    fn default() -> Record {
        Record {
            state: State::INITIAL,
            attempt: None,
            placed: None,
        }
    }
}

fn named<S: Serializer>(state: &State, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(state)
}

fn by_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<State, D::Error> {
    let name = String::deserialize(deserializer)?;
    State::from_str(&name).map_err(serde::de::Error::custom)
}

fn folder(state_dir: &Path) -> PathBuf {
    state_dir.join(DIR)
}

fn read(state_dir: &Path) -> anyhow::Result<Record> {
    let path = folder(state_dir).join(RECORD);
    let unread = || format!("cannot read {}", path.display());
    match std::fs::read(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Record::default()),
        text => serde_json::from_slice(&text.with_context(unread)?).with_context(unread),
    }
}

fn open_lock(state_dir: &Path, name: &str) -> anyhow::Result<File> {
    let folder = folder(state_dir);
    std::fs::create_dir_all(&folder)
        .with_context(|| format!("cannot create {}", folder.display()))?;
    let path = folder.join(name);
    File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))
}

struct Held {
    folder: PathBuf,
    record: Record,
    _lock: File,
}

impl Held {
    fn take(state_dir: &Path) -> anyhow::Result<Held> {
        let lock = open_lock(state_dir, LOCK)?;
        lock.lock()?;
        Held::under(lock, state_dir)
    }

    fn take_if_free(state_dir: &Path) -> anyhow::Result<Option<Held>> {
        let lock = open_lock(state_dir, LOCK)?;
        match lock.try_lock() {
            Ok(()) => Held::under(lock, state_dir).map(Some),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }

    fn under(lock: File, state_dir: &Path) -> anyhow::Result<Held> {
        Ok(Held {
            folder: folder(state_dir),
            record: read(state_dir)?,
            _lock: lock,
        })
    }

    fn moves(&mut self, event: Event, why: &str) -> anyhow::Result<()> {
        let from = self.record.state;
        let to = machines::step(from, event)?;
        self.record.state = to;
        let partial = tempfile::NamedTempFile::new_in(&self.folder)?;
        serde_json::to_writer(&partial, &self.record)?;
        partial.persist(self.folder.join(RECORD))?;
        let attempt = self.record.attempt.as_ref();
        tracing::info!(
            name: "own_build.moved",
            machine = State::NAME,
            from = %from,
            event = %event,
            to = %to,
            commit = attempt.map(|attempt| attempt.commit.as_str()),
            job = attempt.map(|attempt| attempt.job.0),
            why,
            "own_build.moved"
        );
        Ok(())
    }

    fn fails(&mut self, why: &str, now: Timestamp) -> anyhow::Result<()> {
        if let Some(attempt) = &mut self.record.attempt {
            attempt.ended = Some(EndedBadly {
                why: why.to_owned(),
                at: now,
            });
        }
        self.moves(Event::Fail, why)
    }

    fn builds_as(&self, tag: &str) -> Option<&Attempt> {
        self.record
            .attempt
            .as_ref()
            .filter(|attempt| self.record.state == State::Building && attempt.tag == tag)
    }

    fn hears_how_its_job_ended(
        &mut self,
        jobs: &mut Jobs<'_>,
        now: Timestamp,
    ) -> anyhow::Result<()> {
        if self.record.state != State::Building {
            return Ok(());
        }
        let tag = self
            .record
            .attempt
            .as_ref()
            .map(|attempt| attempt.tag.as_str())
            .unwrap_or_default();
        let Some(job) = jobs.by_tag(tag)? else {
            return self.moves(
                Event::Lapse,
                "the state holds no job of this build any more",
            );
        };
        let job = jobs.observe(job.id, now)?;
        if !job.state.is_final() {
            return Ok(());
        }
        match job.ending.map(|ending| ending.ended) {
            Some(Ended::Lost { why }) => {
                self.moves(Event::Lapse, &format!("its job was lost: {why}"))
            }
            Some(ended) => self.fails(
                &format!("its job ended before the build was in place: {ended}"),
                now,
            ),
            None => self.moves(Event::Lapse, "its job ended and nobody saw how"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailedBuild {
    pub commit: String,
    pub why: String,
    pub at: Timestamp,
    pub job: JobId,
    pub output: PathBuf,
}

impl FailedBuild {
    pub fn standing(
        store: &mut Store,
        os: &dyn Os,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<Option<FailedBuild>> {
        if !folder(state_dir).join(RECORD).exists() {
            return Ok(None);
        }
        let mut record = read(state_dir)?;
        if record.state == State::Building
            && let Some(mut held) = Held::take_if_free(state_dir)?
        {
            held.hears_how_its_job_ended(&mut Jobs::new(store, os), now)?;
            record = held.record;
        }
        Ok(record
            .attempt
            .filter(|_| record.state == State::Failed)
            .and_then(|attempt| {
                let ended = attempt.ended?;
                Some(FailedBuild {
                    commit: attempt.commit,
                    why: ended.why,
                    at: ended.at,
                    job: attempt.job,
                    output: attempt.output,
                })
            }))
    }

    pub fn of_the_code_in(
        main: &Path,
        store: &mut Store,
        os: &dyn Os,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<Option<FailedBuild>> {
        let standing = FailedBuild::standing(store, os, state_dir, now)?;
        Ok(
            standing
                .filter(|failed| crate::install::is_the_same_code(main, &failed.commit, "HEAD")),
        )
    }

    pub fn line(&self) -> String {
        format!(
            "the factory's build of its own code at {} failed at {}, and is not tried again until the code changes: {}. Tool servers stay on the build before it. The whole output is in {} (job {})\n",
            crate::checks::short(&self.commit),
            crate::up::local_time(self.at),
            self.why,
            self.output.display(),
            self.job
        )
    }
}
