use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use jiff::Timestamp;
use os::Build;
use serde::Serialize;

use crate::checks::{NEVER_FETCHES, resolve, short};
use crate::update::minute;
use crate::wf_source::{MANIFEST_NAME, Manifests, Pin, Source, crates_used};

const NOT_IN_THE_PROGRAM: [&str; 3] = ["tests", "benches", "examples"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum AsksForAnother {
    Pinned(Apart),
    OwnTree(Apart),
    CannotTell { branch: String, why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Apart {
    pub branch: String,
    pub manifest: String,
    pub running: String,
    pub asked: String,
    pub since: Option<Timestamp>,
    pub command: String,
}

impl AsksForAnother {
    pub fn line(&self) -> String {
        match self {
            AsksForAnother::Pinned(apart) => {
                let since = match apart.since {
                    Some(since) => format!("since {}", minute(since)),
                    None => String::from("since a time this checkout's history does not tell"),
                };
                format!(
                    "the open run is on wf {}, and {} on {}, as last fetched, asks for wf {} {since}; to move the run: {}\n",
                    short(&apart.running),
                    apart.manifest,
                    apart.branch,
                    short(&apart.asked),
                    apart.command
                )
            }
            AsksForAnother::OwnTree(apart) => {
                let since = apart
                    .since
                    .map(|since| format!(" of {}", minute(since)))
                    .unwrap_or_default();
                format!(
                    "the open run is built from {}, which lacks {}{since}, the last commit on {}, as last fetched, that changed a crate {} uses; to move the run: {}\n",
                    short(&apart.running),
                    short(&apart.asked),
                    apart.branch,
                    apart.manifest,
                    apart.command
                )
            }
            AsksForAnother::CannotTell { branch, why } => format!(
                "cannot tell whether the open run is on the wf that {branch}, as last fetched, asks for: {}\n",
                why.split_whitespace().collect::<Vec<_>>().join(" ")
            ),
        }
    }
}

pub struct Asks {
    pub factory: String,
    pub manifest: String,
    pub remote: String,
    pub branch: String,
}

impl Asks {
    pub fn cannot_tell(&self, why: String) -> AsksForAnother {
        AsksForAnother::CannotTell {
            branch: self.shown_branch(),
            why,
        }
    }

    fn shown_branch(&self) -> String {
        format!("{}/{}", self.remote, self.branch)
    }

    fn apart(&self, running: String, asked: String, since: Option<Timestamp>) -> Apart {
        Apart {
            branch: self.shown_branch(),
            manifest: self.manifest.clone(),
            running,
            asked,
            since,
            command: format!(
                "git pull --ff-only {} {} && {} up",
                self.remote, self.branch, self.factory
            ),
        }
    }

    pub fn another_than(
        &self,
        root: &Path,
        state_dir: &Path,
        run: &Build,
        limit: Duration,
    ) -> Option<AsksForAnother> {
        self.compared(root, state_dir, run, limit)
            .unwrap_or_else(|why| Some(self.cannot_tell(format!("{why:#}"))))
    }

    fn compared(
        &self,
        root: &Path,
        state_dir: &Path,
        run: &Build,
        limit: Duration,
    ) -> anyhow::Result<Option<AsksForAnother>> {
        let tracking = format!("refs/remotes/{}/{}", self.remote, self.branch);
        let fetched = Fetched {
            git: lane::Git::limited_to(limit),
            root,
            tip: resolve(root, &tracking)?.with_context(|| {
                format!(
                    "{} has no {tracking}: run git fetch {}",
                    root.display(),
                    self.remote
                )
            })?,
        };
        let manifests = fetched.manifests_at(&fetched.tip)?;
        let source = Source::read(&manifests, &self.manifest)?;
        let running = crate::run_copy::revision_of(state_dir, run, limit)?;
        match source {
            Source::Commit(pin) if running.starts_with(&pin.revision) => Ok(None),
            Source::Commit(pin) => {
                let since = Fetched {
                    git: lane::Git::limited_to(limit / 3),
                    ..fetched
                }
                .pinned_since(&self.manifest, &pin)
                .unwrap_or_else(|why| {
                    tracing::warn!(name: "status.pinned_since_unknown", why = format!("{why:#}"), "status.pinned_since_unknown");
                    None
                });
                Ok(Some(AsksForAnother::Pinned(self.apart(
                    running,
                    pin.revision,
                    since,
                ))))
            }
            Source::Folder(_) => {
                let code = code_of(crates_used(&manifests, &self.manifest)?);
                let (changed, at) = fetched.last_change_of(&code)?.with_context(|| {
                    format!(
                        "the history of {} here holds no change of the crates {} uses",
                        self.shown_branch(),
                        self.manifest
                    )
                })?;
                if crate::run_copy::is_in(root, &changed, &running)?
                    || fetched.has_the_same(&code, &running)?
                {
                    return Ok(None);
                }
                Ok(Some(AsksForAnother::OwnTree(self.apart(
                    running,
                    changed,
                    Some(at),
                ))))
            }
        }
    }
}

fn code_of(crates: impl IntoIterator<Item = PathBuf>) -> Vec<String> {
    crates
        .into_iter()
        .flat_map(|folder| {
            let all = if folder.as_os_str().is_empty() {
                String::from(".")
            } else {
                format!(":(top,literal){}", folder.display())
            };
            let left_out = NOT_IN_THE_PROGRAM
                .map(|name| format!(":(top,exclude,literal){}", folder.join(name).display()));
            std::iter::once(all).chain(left_out)
        })
        .collect()
}

pub fn manifests_at(
    root: &Path,
    commit: &str,
    limit: Duration,
) -> anyhow::Result<Manifests<'static>> {
    Fetched {
        git: lane::Git::limited_to(limit),
        root,
        tip: commit.to_owned(),
    }
    .manifests_at(commit)
}

struct Fetched<'a> {
    git: lane::Git<'static>,
    root: &'a Path,
    tip: String,
}

impl Fetched<'_> {
    fn says(&self, args: &[&str]) -> anyhow::Result<String> {
        let ran = self.git.ran_with(self.root, args, &[NEVER_FETCHES])?;
        if ran.code != Some(0) {
            bail!("git {} failed: {}", args.join(" "), ran.stderr.trim());
        }
        Ok(ran.stdout)
    }

    fn manifests_at(&self, commit: &str) -> anyhow::Result<Manifests<'static>> {
        let listed = self.says(&["ls-tree", "-r", "-z", "--full-tree", commit])?;
        let (objects, paths): (Vec<&str>, Vec<PathBuf>) = listed
            .split('\0')
            .filter_map(|entry| {
                let (about, path) = entry.split_once('\t')?;
                let path = PathBuf::from(path);
                let object = about.split_once(" blob ")?.1;
                path.ends_with(MANIFEST_NAME).then_some((object, path))
            })
            .unzip();
        let mut texts = BTreeMap::new();
        self.git
            .each_blob::<anyhow::Error>(self.root, &[NEVER_FETCHES], &objects, |at, blob| {
                let mut text = Vec::new();
                blob.read_to_end(&mut text)?;
                texts.insert(
                    paths[at].clone(),
                    String::from_utf8_lossy(&text).into_owned(),
                );
                Ok(())
            })
            .with_context(|| format!("cannot read the manifests of {}", short(commit)))?;
        Ok(Manifests::AtCommit(texts))
    }

    fn pinned_since(&self, manifest: &str, pin: &Pin) -> anyhow::Result<Option<Timestamp>> {
        let named = format!("-S{}", pin.revision);
        let every_manifest = format!(":(top,glob)**/{MANIFEST_NAME}");
        let listed = self.says(&[
            "log",
            "--first-parent",
            "-m",
            "-i",
            "--no-show-signature",
            "--format=%ct %P",
            &named,
            &self.tip,
            "--",
            &every_manifest,
        ])?;
        for line in listed.lines().filter(|line| !line.is_empty()) {
            let mut words = line.split(' ');
            let at = Timestamp::from_second(words.next().unwrap_or_default().parse()?)?;
            let Some(before) = words.next().filter(|parent| !parent.is_empty()) else {
                let shallow = self.says(&["rev-parse", "--is-shallow-repository"])?;
                return Ok((shallow.trim() == "false").then_some(at));
            };
            let already = matches!(
                Source::read(&self.manifests_at(before)?, manifest),
                Ok(Source::Commit(earlier)) if earlier.revision == pin.revision
            );
            if !already {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    fn last_change_of(&self, code: &[String]) -> anyhow::Result<Option<(String, Timestamp)>> {
        let mut args = vec![
            "rev-list",
            "--first-parent",
            "-1",
            "--timestamp",
            &self.tip,
            "--",
        ];
        args.extend(code.iter().map(String::as_str));
        self.says(&args)?
            .trim()
            .split_once(' ')
            .map(|(at, commit)| Ok((commit.to_owned(), Timestamp::from_second(at.parse()?)?)))
            .transpose()
    }

    fn has_the_same(&self, code: &[String], running: &str) -> anyhow::Result<bool> {
        let mut args = vec!["diff-tree", "-r", "--name-only", running, &self.tip, "--"];
        args.extend(code.iter().map(String::as_str));
        Ok(self.says(&args)?.is_empty())
    }
}
