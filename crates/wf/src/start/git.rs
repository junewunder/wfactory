use std::io::{Read, Seek};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use wait_timeout::ChildExt;

use super::Start;

const CHANGES_NOTHING_AND_PRINTS_PLAINLY: [&str; 7] = [
    "--no-optional-locks",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.quotePath=false",
    "-c",
    "log.showSignature=false",
];
const NO_PROTOCOL: &str = "none";
const NO_LAZY_FETCH_ENV: &str = "GIT_NO_LAZY_FETCH";
const NOT_THERE: i32 = 1;

#[derive(Debug, Clone, Copy)]
pub(super) struct GitTime {
    began: Instant,
    limit: Duration,
}

#[derive(Debug, thiserror::Error)]
#[error("git {asked} was stopped: the time it was given was over")]
pub(super) struct OutOfTime {
    asked: String,
}

struct Ran {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

pub(crate) fn changes_nothing_in(folder: &Path) -> Command {
    let mut command = Command::new("git");
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    command
        .args(CHANGES_NOTHING_AND_PRINTS_PLAINLY)
        .current_dir(folder)
        .env(lane::GIT_PROTOCOLS_ENV, NO_PROTOCOL)
        .env(NO_LAZY_FETCH_ENV, "1");
    command
}

impl GitTime {
    pub(super) fn of(limit: Duration) -> GitTime {
        GitTime {
            began: os::call_began(),
            limit,
        }
    }

    fn left(self) -> Duration {
        self.limit.saturating_sub(self.began.elapsed())
    }
}

impl Start {
    pub fn git(&self, args: &[&str]) -> anyhow::Result<String> {
        let ran = self.run_git(args)?;
        if !ran.status.success() {
            bail!(
                "git {} in {} failed with {}: {}",
                args.join(" "),
                self.folder.display(),
                ran.status,
                ran.stderr.trim()
            );
        }
        Ok(ran.stdout.trim_end().to_owned())
    }

    pub(crate) fn commit_at(&self, revision: &str) -> anyhow::Result<Option<String>> {
        self.unless_none(&["rev-parse", "--verify", "--quiet", revision])
    }

    pub(crate) fn unless_none(&self, args: &[&str]) -> anyhow::Result<Option<String>> {
        let ran = self.run_git(args)?;
        if ran.status.code() == Some(NOT_THERE) {
            return Ok(None);
        }
        if !ran.status.success() {
            bail!("git {} failed: {}", args.join(" "), ran.stderr.trim());
        }
        Ok(Some(ran.stdout.trim_end().to_owned()))
    }

    fn run_git(&self, args: &[&str]) -> anyhow::Result<Ran> {
        let mut stdout = tempfile::tempfile().context("cannot make a file for git's answer")?;
        let mut stderr = tempfile::tempfile().context("cannot make a file for git's errors")?;
        let mut child = changes_nothing_in(&self.folder)
            .args(args)
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()
            .with_context(|| format!("cannot run git in {}", self.folder.display()))?;
        let Some(status) = child.wait_timeout(self.git_time.left())? else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(OutOfTime {
                asked: args.join(" "),
            }
            .into());
        };
        Ok(Ran {
            status,
            stdout: read_back(&mut stdout)?,
            stderr: read_back(&mut stderr)?,
        })
    }
}

fn read_back(file: &mut std::fs::File) -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    file.rewind()
        .and_then(|()| file.read_to_end(&mut bytes))
        .context("cannot read git's answer")?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
