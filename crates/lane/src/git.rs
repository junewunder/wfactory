use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use wait_timeout::ChildExt;

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("cannot run {program} {args} in {}: {source}", dir.display())]
    Spawn {
        program: String,
        args: String,
        dir: PathBuf,
        source: std::io::Error,
    },
    #[error("{program} {args} in {} gave no answer within {limit:?}", dir.display())]
    TimedOut {
        program: String,
        args: String,
        dir: PathBuf,
        limit: Duration,
    },
    #[error(
        "GitHub refused {program} {args} in {} for its rate limit ({why}), and gh calls from this machine wait until {until}: nothing is wrong with the work, so the call is made again after that",
        dir.display()
    )]
    RateLimited {
        program: String,
        args: String,
        dir: PathBuf,
        until: jiff::Timestamp,
        why: String,
    },
    #[error("{program} {args} in {} failed with {code}: {stderr}", dir.display())]
    Failed {
        program: String,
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
    pub fn ran(&self, dir: &Path, args: &[&str]) -> Result<Ran, ToolError> {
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

    fn ran_once(&self, dir: &Path, args: &[&str]) -> Result<Ran, ToolError> {
        self.ran_with(dir, args, &[])
    }

    pub fn ran_with(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<Ran, ToolError> {
        let mut env = env.to_vec();
        env.push(("GIT_TERMINAL_PROMPT", "0"));
        let ran = ran_with_limit(Path::new("git"), dir, args, self.limit, &env)?;
        tracing::debug!(name: "git.run", args = args.join(" "), dir = %dir.display(), code = ran.code, "git.run");
        Ok(ran)
    }

    pub fn run(&self, dir: &Path, args: &[&str]) -> Result<String, ToolError> {
        let ran = self.ran(dir, args)?;
        if ran.code == Some(0) {
            Ok(ran.stdout.trim_end().to_owned())
        } else {
            Err(failed(dir, args, &ran))
        }
    }

    pub fn bytes(
        &self,
        dir: &Path,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> Result<Vec<u8>, ToolError> {
        self.bytes_with(dir, args, &[], input)
    }

    pub fn bytes_with(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &str)],
        input: Option<&[u8]>,
    ) -> Result<Vec<u8>, ToolError> {
        let mut env = env.to_vec();
        env.push(("GIT_TERMINAL_PROMPT", "0"));
        let ran = ran_bytes(Path::new("git"), dir, args, self.limit, &env, input)?;
        tracing::debug!(name: "git.run", args = args.join(" "), dir = %dir.display(), code = ran.code, "git.run");
        if ran.code == Some(0) {
            Ok(ran.stdout)
        } else {
            Err(failed(
                dir,
                args,
                &Ran {
                    code: ran.code,
                    stdout: String::new(),
                    stderr: String::from_utf8_lossy(&ran.stderr).into_owned(),
                },
            ))
        }
    }

    fn joined(&self, dir: &Path, onto: &str, dropped: &[String]) -> Result<String, ToolError> {
        if dropped.is_empty() {
            return Ok(onto.to_owned());
        }
        let tree = format!("{onto}^{{tree}}");
        let mut args = AUTHOR.to_vec();
        args.extend(["commit-tree", &tree, "-m", "not replayed", "-p", onto]);
        for cut in dropped {
            args.extend(["-p", cut]);
        }
        self.run(dir, &args)
    }

    pub fn rebase(
        &self,
        dir: &Path,
        onto: &str,
        dropped: &[String],
    ) -> Result<Option<String>, ToolError> {
        let not_replayed = self.joined(dir, onto, dropped)?;
        let mut args = AUTHOR.to_vec();
        args.extend(["rebase", "-q", "--no-update-refs"]);
        if !dropped.is_empty() {
            args.extend(["--no-keep-empty", "--onto", onto]);
        }
        args.push(&not_replayed);
        let ran = self.ran(dir, &args);
        if matches!(&ran, Ok(ran) if ran.code == Some(0)) {
            return self.head(dir).map(Some);
        }
        if self.rebasing(dir)? {
            let unmerged = self.run(dir, &["ls-files", "--unmerged"]);
            self.run(dir, &["rebase", "--abort"])?;
            if ran.is_ok() && !unmerged?.is_empty() {
                return Ok(None);
            }
        }
        Err(failed(dir, &args, &ran?))
    }

    pub fn rebasing(&self, dir: &Path) -> Result<bool, ToolError> {
        for state in ["rebase-merge", "rebase-apply"] {
            let path = PathBuf::from(self.run(dir, &["rev-parse", "--git-path", state])?);
            if dir.join(path).exists() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn head(&self, dir: &Path) -> Result<String, ToolError> {
        self.run(dir, &["rev-parse", "HEAD"])
    }

    pub fn is_clean(&self, dir: &Path) -> Result<bool, ToolError> {
        Ok(self.run(dir, &["status", "--porcelain"])?.is_empty())
    }

    pub fn restore(&self, dir: &Path, commit: &str) -> Result<(), ToolError> {
        self.run(dir, &["reset", "-q", "--hard", commit])?;
        self.run(dir, &["clean", "-q", "-f", "-d"])?;
        Ok(())
    }

    pub fn each_blob<E: From<ToolError>>(
        &self,
        dir: &Path,
        env: &[(&str, &str)],
        objects: &[&str],
        mut each: impl FnMut(usize, &mut dyn Read) -> Result<(), E>,
    ) -> Result<(), E> {
        let args = ["cat-file", "--batch"];
        let failed = |stderr: String| ToolError::Failed {
            program: String::from("git"),
            args: args.join(" "),
            dir: dir.to_path_buf(),
            code: String::from("no blob"),
            stderr,
        };
        let mut child = Command::new("git")
            .args(args)
            .current_dir(dir)
            .envs(env.iter().copied())
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| ToolError::Spawn {
                program: String::from("git"),
                args: args.join(" "),
                dir: dir.to_path_buf(),
                source,
            })?;
        let (Some(mut asked), Some(answers)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed(String::from("its pipes were not open")).into());
        };
        let mut answers = std::io::BufReader::new(answers);
        let io = |error: std::io::Error| failed(error.to_string());
        let read = (|| -> Result<(), E> {
            use std::io::{BufRead, Write};
            for (index, object) in objects.iter().enumerate() {
                asked
                    .write_all(format!("{object}\n").as_bytes())
                    .and_then(|()| asked.flush())
                    .map_err(io)?;
                let mut header = String::new();
                answers.read_line(&mut header).map_err(io)?;
                let size: u64 = match header.trim_end().split(' ').collect::<Vec<_>>()[..] {
                    [_, "blob", size] => size.parse().map_err(|_| failed(header.clone()))?,
                    _ => return Err(failed(header.trim_end().to_owned()).into()),
                };
                let mut blob = (&mut answers).take(size);
                each(index, &mut blob)?;
                std::io::copy(&mut blob, &mut std::io::sink()).map_err(io)?;
                let mut end = [0u8; 1];
                answers.read_exact(&mut end).map_err(io)?;
            }
            Ok(())
        })();
        drop(asked);
        if read.is_err() {
            let _ = child.kill();
        }
        let _ = child.wait();
        read
    }

    pub fn commit_all(&self, dir: &Path, message: &str) -> Result<bool, ToolError> {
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

pub fn failed(dir: &Path, args: &[&str], ran: &Ran) -> ToolError {
    failed_running("git", dir, args, ran)
}

pub fn failed_running(program: &str, dir: &Path, args: &[&str], ran: &Ran) -> ToolError {
    ToolError::Failed {
        program: program.to_owned(),
        args: args.join(" "),
        dir: dir.to_path_buf(),
        code: ran.code.map_or_else(
            || String::from("a signal"),
            |code| format!("exit code {code}"),
        ),
        stderr: ran.stderr.trim().to_owned(),
    }
}

pub fn ran_with_limit(
    program: &Path,
    dir: &Path,
    args: &[&str],
    limit: Duration,
    env: &[(&str, &str)],
) -> Result<Ran, ToolError> {
    let ran = ran_bytes(program, dir, args, limit, env, None)?;
    Ok(Ran {
        code: ran.code,
        stdout: String::from_utf8_lossy(&ran.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&ran.stderr).into_owned(),
    })
}

pub struct RanBytes {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

fn ran_bytes(
    program: &Path,
    dir: &Path,
    args: &[&str],
    limit: Duration,
    env: &[(&str, &str)],
    input: Option<&[u8]>,
) -> Result<RanBytes, ToolError> {
    let shown = args.join(" ");
    let name = program.display().to_string();
    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .envs(env.iter().copied())
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| ToolError::Spawn {
            program: name.clone(),
            args: shown.clone(),
            dir: dir.to_path_buf(),
            source,
        })?;
    if let (Some(input), Some(mut pipe)) = (input, child.stdin.take()) {
        let input = input.to_vec();
        std::thread::spawn(move || {
            use std::io::Write;
            let _ = pipe.write_all(&input);
        });
    }
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let timed_out = || ToolError::TimedOut {
        program: name.clone(),
        args: shown.clone(),
        dir: dir.to_path_buf(),
        limit,
    };
    let status = match child.wait_timeout(limit) {
        Ok(Some(status)) => status,
        Ok(None) | Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(timed_out());
        }
    };
    let collect = |receiver: mpsc::Receiver<Vec<u8>>| receiver.recv_timeout(limit);
    Ok(RanBytes {
        code: status.code(),
        stdout: collect(stdout).map_err(|_| timed_out())?,
        stderr: collect(stderr).map_err(|_| timed_out())?,
    })
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    match pipe {
        None => {
            let _ = sender.send(Vec::new());
        }
        Some(mut pipe) => {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                let _ = sender.send(bytes);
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
