use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use wait_timeout::ChildExt;

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("cannot run git {args} in {}: {source}", dir.display())]
    Spawn {
        args: String,
        dir: PathBuf,
        source: std::io::Error,
    },
    #[error("git {args} in {} gave no answer within {limit:?}", dir.display())]
    TimedOut {
        args: String,
        dir: PathBuf,
        limit: Duration,
    },
    #[error("git {args} in {} failed with {code}: {stderr}", dir.display())]
    Failed {
        args: String,
        dir: PathBuf,
        code: String,
        stderr: String,
    },
}

pub struct Ran {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Copy)]
pub struct Git {
    pub limit: Duration,
}

pub const AUTHOR: [&str; 6] = [
    "-c",
    "user.name=wf",
    "-c",
    "user.email=wf@localhost",
    "-c",
    "commit.gpgsign=false",
];

impl Git {
    pub fn ran(&self, dir: &Path, args: &[&str]) -> Result<Ran, GitError> {
        let mut tries = 1;
        loop {
            let ran = self.ran_once(dir, args)?;
            if ran.code == Some(0) || !held_by_another_git(&ran.stderr) || tries == LOCK_TRIES {
                return Ok(ran);
            }
            tracing::debug!(name: "git.locked", args = args.join(" "), tries, "git.locked");
            std::thread::sleep(LOCK_PAUSE * tries);
            tries += 1;
        }
    }

    fn ran_once(&self, dir: &Path, args: &[&str]) -> Result<Ran, GitError> {
        let shown = args.join(" ");
        let mut child = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| GitError::Spawn {
                args: shown.clone(),
                dir: dir.to_path_buf(),
                source,
            })?;
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let timed_out = || GitError::TimedOut {
            args: shown.clone(),
            dir: dir.to_path_buf(),
            limit: self.limit,
        };
        let status = match child.wait_timeout(self.limit) {
            Ok(Some(status)) => status,
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(timed_out());
            }
        };
        let collect = |receiver: mpsc::Receiver<String>| receiver.recv_timeout(self.limit);
        let ran = Ran {
            code: status.code(),
            stdout: collect(stdout).map_err(|_| timed_out())?,
            stderr: collect(stderr).map_err(|_| timed_out())?,
        };
        tracing::debug!(name: "git.run", args = shown, dir = %dir.display(), code = ran.code, "git.run");
        Ok(ran)
    }

    pub fn run(&self, dir: &Path, args: &[&str]) -> Result<String, GitError> {
        let ran = self.ran(dir, args)?;
        if ran.code == Some(0) {
            Ok(ran.stdout.trim_end().to_owned())
        } else {
            Err(failed(dir, args, &ran))
        }
    }

    pub fn rebasing(&self, dir: &Path) -> Result<bool, GitError> {
        for state in ["rebase-merge", "rebase-apply"] {
            let path = PathBuf::from(self.run(dir, &["rev-parse", "--git-path", state])?);
            if dir.join(path).exists() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn head(&self, dir: &Path) -> Result<String, GitError> {
        self.run(dir, &["rev-parse", "HEAD"])
    }

    pub fn is_clean(&self, dir: &Path) -> Result<bool, GitError> {
        Ok(self.run(dir, &["status", "--porcelain"])?.is_empty())
    }

    pub fn restore(&self, dir: &Path, commit: &str) -> Result<(), GitError> {
        self.run(dir, &["reset", "-q", "--hard", commit])?;
        self.run(dir, &["clean", "-q", "-f", "-d"])?;
        Ok(())
    }

    pub fn commit_all(&self, dir: &Path, message: &str) -> Result<bool, GitError> {
        if self.is_clean(dir)? {
            return Ok(false);
        }
        self.run(dir, &["add", "-A"])?;
        let mut args: Vec<&str> = AUTHOR.to_vec();
        args.extend(["commit", "-q", "-m", message]);
        self.run(dir, &args)?;
        Ok(true)
    }
}

pub const LOCK_TRIES: u32 = 8;
pub const LOCK_PAUSE: Duration = Duration::from_millis(50);

pub fn held_by_another_git(stderr: &str) -> bool {
    stderr.contains(".lock': File exists") || stderr.contains("cannot lock ref")
}

pub fn failed(dir: &Path, args: &[&str], ran: &Ran) -> GitError {
    GitError::Failed {
        args: args.join(" "),
        dir: dir.to_path_buf(),
        code: ran.code.map_or_else(
            || String::from("a signal"),
            |code| format!("exit code {code}"),
        ),
        stderr: ran.stderr.trim().to_owned(),
    }
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    match pipe {
        None => {
            let _ = sender.send(String::new());
        }
        Some(mut pipe) => {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
            });
        }
    }
    receiver
}

#[cfg(test)]
mod tests {
    use super::held_by_another_git;

    #[test]
    fn a_lock_held_by_another_git_is_told_apart_from_a_real_failure() {
        assert!(held_by_another_git(
            "fatal: Unable to create '/r/.git/refs/remotes/origin/main.lock': File exists."
        ));
        assert!(held_by_another_git(
            "error: cannot lock ref 'refs/remotes/origin/main': is at abc but expected def"
        ));
        assert!(!held_by_another_git(
            "CONFLICT (content): Merge conflict in greeting.txt"
        ));
    }
}
