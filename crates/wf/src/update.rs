mod earlier;
mod moving;
mod pins;
mod queued;
mod release;

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::checks::short;
use crate::output::Render;
use crate::wf_source::{Manifests, PACKAGE, Pin, Source};
pub use earlier::Earlier;
pub(crate) use moving::{BRANCHES, TREE, UPDATES_DIR};
pub use moving::{Interrupted, Moving};
pub use queued::Queue;
pub(crate) use release::{ReleaseAnswer, moves_the_pin};

const KEPT_FILE: &str = "wf-behind.json";
const ASKING_LIMIT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dated {
    revision: String,
    date: Option<Timestamp>,
}

impl Dated {
    fn in_words(&self) -> String {
        match self.date {
            Some(date) => format!("{} of {}", short(&self.revision), minute(date)),
            None => short(&self.revision).to_owned(),
        }
    }
}

pub fn minute(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

fn counted(count: u64, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        many => format!("{many} {one}s"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stands {
    Newest,
    Behind { merges: u64, commits: u64 },
    NotHeld,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checked {
    checked_at: Timestamp,
    manifest: String,
    repository: String,
    pinned: Dated,
    newest: Dated,
    stands: Stands,
}

struct History {
    git: lane::Git<'static>,
    dir: tempfile::TempDir,
}

const NAMES_OF_THE_DEFAULT_BRANCH: [&str; 3] = ["--single-branch", "--no-tags", "--filter=tree:0"];
const BARE: &str = "wf.git";
const WHOLE: [&str; 0] = [];

impl History {
    fn cloned(repository: &str, how: &[&str]) -> anyhow::Result<History> {
        let history = History {
            git: lane::Git::limited_to(ASKING_LIMIT),
            dir: tempfile::tempdir().context("cannot make a folder for wf's history")?,
        };
        history
            .git
            .run(
                history.dir.path(),
                &[
                    &["clone", "--quiet", "--bare"],
                    how,
                    &["--", repository, BARE],
                ]
                .concat(),
            )
            .with_context(|| format!("cannot read the history of {repository}"))?;
        Ok(history)
    }

    fn repository(&self) -> PathBuf {
        self.dir.path().join(BARE)
    }

    fn lists(&self, args: &[&str]) -> anyhow::Result<String> {
        let args = [&["--git-dir=wf.git", "rev-list"], args].concat();
        Ok(self.git.run(self.dir.path(), &args)?)
    }

    fn commits(&self) -> anyhow::Result<Vec<Dated>> {
        self.lists(&["--timestamp", "HEAD"])?
            .lines()
            .map(|line| {
                let (seconds, revision) = line
                    .split_once(' ')
                    .with_context(|| format!("git rev-list --timestamp printed {line:?}"))?;
                Ok(Dated {
                    revision: revision.to_owned(),
                    date: Some(Timestamp::from_second(seconds.parse()?)?),
                })
            })
            .collect()
    }

    fn since(&self, pinned: &str, which: &[&str]) -> anyhow::Result<u64> {
        let range = format!("{pinned}..HEAD");
        let args = [&["--count"], which, &[range.as_str()]].concat();
        Ok(self.lists(&args)?.parse()?)
    }
}

impl Checked {
    fn asked(manifest: &str, pin: &Pin, checked_at: Timestamp) -> anyhow::Result<Checked> {
        let history = History::cloned(&pin.repository, &NAMES_OF_THE_DEFAULT_BRANCH)?;
        let commits = history.commits()?;
        let newest = commits
            .first()
            .with_context(|| format!("the default branch of {} is empty", pin.repository))?;
        let matching: Vec<&Dated> = commits
            .iter()
            .filter(|commit| commit.revision.starts_with(&pin.revision))
            .collect();
        let (pinned, stands) = match matching[..] {
            [] => (
                Dated {
                    revision: pin.revision.clone(),
                    date: None,
                },
                Stands::NotHeld,
            ),
            [pinned] if pinned == newest => (pinned.clone(), Stands::Newest),
            [pinned] => (
                pinned.clone(),
                Stands::Behind {
                    merges: history.since(&pinned.revision, &["--merges", "--first-parent"])?,
                    commits: history.since(&pinned.revision, &[])?,
                },
            ),
            _ => bail!(
                "{} commits of {} start with {}: give rev the whole id in the dependency on {PACKAGE} that {manifest} builds with",
                matching.len(),
                pin.repository,
                pin.revision
            ),
        };
        Ok(Checked {
            checked_at,
            manifest: manifest.to_owned(),
            repository: pin.repository.clone(),
            pinned,
            newest: newest.clone(),
            stands,
        })
    }

    fn keep(&self, state_dir: &Path) -> anyhow::Result<()> {
        let path = state_dir.join(KEPT_FILE);
        let cannot = || format!("cannot keep the answer in {}", path.display());
        let partial = tempfile::NamedTempFile::new_in(state_dir).with_context(cannot)?;
        std::fs::write(partial.path(), serde_json::to_vec(self)?).with_context(cannot)?;
        partial.persist(&path).with_context(cannot)?;
        Ok(())
    }

    fn kept(state_dir: &Path) -> anyhow::Result<Option<Checked>> {
        let path = state_dir.join(KEPT_FILE);
        let cannot = || format!("cannot read {}", path.display());
        match std::fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            read => Ok(Some(
                serde_json::from_slice(&read.with_context(cannot)?).with_context(cannot)?,
            )),
        }
    }

    fn is_about(&self, pin: &Pin) -> bool {
        self.repository == pin.repository && self.pinned.revision.starts_with(&pin.revision)
    }

    fn says(&self) -> String {
        let pinned = self.pinned.in_words();
        let newest = self.newest.in_words();
        match self.stands {
            Stands::Newest => format!("the pinned wf {pinned} is the newest"),
            Stands::Behind { merges, commits } => format!(
                "the pinned wf {pinned} is {} ({}) behind the newest, {newest}",
                counted(merges, "merge"),
                counted(commits, "commit")
            ),
            Stands::NotHeld => format!(
                "the pinned wf {pinned} is not on the default branch of {}, so how far it is behind the newest, {newest}, cannot be counted",
                self.repository
            ),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Answer {
    NoPin { manifest: String, folder: String },
    Checked(Checked),
}

impl Answer {
    pub fn asked_now(
        top: &Path,
        manifest: &str,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
    ) -> anyhow::Result<Answer> {
        let pin = match Source::read(&Manifests::InCheckout(top), manifest)? {
            Source::Folder(folder) => {
                return Ok(Answer::NoPin {
                    manifest: manifest.to_owned(),
                    folder,
                });
            }
            Source::Commit(pin) => pin,
        };
        let checked = Checked::asked(manifest, &pin, clock())?;
        checked.keep(state_dir)?;
        Ok(Answer::Checked(checked))
    }
}

impl Render for Answer {
    fn human(&self) -> String {
        match self {
            Answer::NoPin { manifest, folder } => {
                format!("there is no pin: {manifest} builds wf from the folder {folder}")
            }
            Answer::Checked(checked) => checked.says(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct LastChecked {
    age_seconds: u64,
    #[serde(flatten)]
    checked: Checked,
}

impl LastChecked {
    pub fn behind(
        top: Option<&Path>,
        manifest: &str,
        state_dir: &Path,
        now: Timestamp,
    ) -> Option<LastChecked> {
        let checked = Checked::kept(state_dir).unwrap_or_else(|why| {
            tracing::warn!(name: "status.wf_behind_unknown", why = format!("{why:#}"), "status.wf_behind_unknown");
            None
        })?;
        let still_pinned = top.is_none_or(|top| {
            matches!(Source::read(&Manifests::InCheckout(top), manifest), Ok(Source::Commit(pin)) if checked.is_about(&pin))
        });
        (still_pinned && checked.stands != Stands::Newest).then(|| LastChecked {
            age_seconds: now
                .duration_since(checked.checked_at)
                .as_secs()
                .max(0)
                .unsigned_abs(),
            checked,
        })
    }

    pub fn line(&self) -> String {
        let age = i64::try_from(self.age_seconds).unwrap_or(i64::MAX);
        format!(
            "{}; checked {} ago, update --check asks again\n",
            self.checked.says(),
            lane::age_in_words(jiff::SignedDuration::from_secs(age))
        )
    }
}
