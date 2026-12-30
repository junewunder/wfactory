mod commits;

pub use commits::Commits;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use wait_timeout::ChildExt;

use crate::stale_lock::TreesOf;

const GIT_PROGRAM: &str = "git";
const TAKEN_AS_IT_IS: &[u8] = b"./";
const NONE_IGNORED: i32 = 1;
const SOMETHING_STAGED: i32 = 1;
const NO_SUCH_ISSUE: &str = "could not resolve to an issue";
const FINDER_STORE: &str = ".DS_Store";
const SIDECAR_PREFIX: &str = "._";

pub(crate) fn finder_file(path: &[u8]) -> bool {
    let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or_default();
    name == FINDER_STORE.as_bytes()
        || (name.starts_with(SIDECAR_PREFIX.as_bytes()) && name.len() > SIDECAR_PREFIX.len())
}

fn status_line(entry: &[u8]) -> String {
    let entry = String::from_utf8_lossy(entry);
    if let Some(path) = entry.strip_prefix("? ") {
        return format!("?? {}", path.escape_debug());
    }
    let fields = if entry.starts_with("u ") { 11 } else { 9 };
    let mut parts = entry.splitn(fields, ' ');
    let letters = parts.nth(1).unwrap_or_default().replace('.', " ");
    let path = parts.last().unwrap_or(&entry);
    format!("{letters} {}", path.escape_debug())
}

pub(crate) fn stage_changes<E>(
    mut run: impl FnMut(&[&str]) -> Result<(), E>,
    may_track_finder_files: bool,
) -> Result<(), E> {
    if may_track_finder_files {
        run(&["add", "-u"])?;
    }
    run(&[
        "add",
        "-A",
        "--",
        &format!(":(top,glob,exclude)**/{FINDER_STORE}"),
        &format!(":(top,glob,exclude)**/{SIDECAR_PREFIX}?*"),
    ])
}

#[derive(Clone, Copy)]
pub struct Tool<'p> {
    program: &'p Path,
    shown: fn(&[&str]) -> String,
}

impl<'p> Tool<'p> {
    pub(crate) fn git() -> Tool<'static> {
        Tool {
            program: Path::new(GIT_PROGRAM),
            shown,
        }
    }

    pub fn gh(program: &'p Path) -> Tool<'p> {
        Tool {
            program,
            shown: crate::gh_log::shown,
        }
    }

    pub fn given_no_words(program: &'p Path) -> Tool<'p> {
        Tool {
            program,
            shown: |args| args.join(" "),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("GitHub sign-in failed: {why}. Check the token command in wf/github.toml")]
    SignIn { why: &'static str },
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
    #[error(transparent)]
    UnclearTrees(#[from] git_places::UnclearTrees),
}

impl ToolError {
    pub(crate) fn is_a_lock_another_git_holds(&self) -> bool {
        matches!(self, ToolError::Failed { stderr, .. } if held_by_another_git(stderr))
    }

    pub fn unanswered(&self) -> Option<String> {
        match self {
            ToolError::Failed {
                program,
                args,
                stderr,
                ..
            } if program != "git" || crate::outage::asks_a_remote(args) => {
                crate::outage::unanswered_in(stderr)
            }
            ToolError::TimedOut {
                program,
                args,
                limit,
                ..
            } if program != "git" || crate::outage::asks_a_remote(args) => Some(format!(
                "{program} {} gave no answer within {limit:?}",
                crate::outage::verb_of(args)
            )),
            _ => None,
        }
    }

    pub(crate) fn is_a_failed_github_call(&self) -> bool {
        let (ToolError::Spawn { program, args, .. }
        | ToolError::TimedOut { program, args, .. }
        | ToolError::RateLimited { program, args, .. }
        | ToolError::Failed { program, args, .. }) = self
        else {
            return matches!(self, ToolError::SignIn { .. });
        };
        (program != "git" || crate::outage::asks_a_remote(args)) && !self.no_such_issue()
    }

    pub(crate) fn no_such_issue(&self) -> bool {
        matches!(
            self,
            ToolError::Failed { stderr, .. }
                if stderr.to_ascii_lowercase().contains(NO_SUCH_ISSUE)
        )
    }

    pub fn says_nothing_about_the_work(&self) -> bool {
        matches!(
            self,
            ToolError::RateLimited { .. } | ToolError::SignIn { .. }
        ) || self.unanswered().is_some()
    }
}

pub struct Ran {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone, Copy)]
pub struct Git<'s> {
    pub limit: Duration,
    pub(crate) commits: &'s Commits,
    pub(crate) trees_of: Option<TreesOf<'s>>,
    pub(crate) environment: Option<&'s BTreeMap<String, String>>,
}

pub const GIT_PROTOCOLS_ENV: &str = "GIT_ALLOW_PROTOCOL";
pub const WFS_OWN_GIT: &str = "WF_ITS_OWN_GIT";

pub const AUTHOR: [&str; 6] = [
    "-c",
    "user.name=wf",
    "-c",
    "user.email=wf@localhost",
    "-c",
    "commit.gpgsign=false",
];

impl Git<'static> {
    pub const fn limited_to(limit: Duration) -> Git<'static> {
        Git {
            limit,
            trees_of: None,
            commits: &Commits::Wf,
            environment: None,
        }
    }
}

impl Git<'_> {
    fn command(&self) -> Command {
        let mut command = Command::new(GIT_PROGRAM);
        if let Some(env) = self.environment {
            command.env_clear().envs(env);
        }
        command
    }

    fn ran_git(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &str)],
        input: Option<&[u8]>,
    ) -> Result<RanBytes, ToolError> {
        let mut command = self.command();
        if matches!(args.first(), Some(&("log" | "show" | "reflog"))) {
            command.args(["-c", "log.showSignature=false"]);
        }
        command.args(args).envs(env.iter().copied());
        let ran = ran_shown_as(shown(args), command, dir, self.limit, input)?;
        tracing::debug!(name: "git.run", args = shown(args), dir = %dir.display(), code = ran.code, "git.run");
        Ok(ran)
    }

    pub fn ran(&self, dir: &Path, args: &[&str]) -> Result<Ran, ToolError> {
        self.ran_retrying(dir, args, &[])
    }

    fn ran_retrying(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<Ran, ToolError> {
        let mut tries = 1;
        loop {
            let ran = self.ran_with(dir, args, env)?;
            if ran.code == Some(0) || !held_by_another_git(&ran.stderr) {
                return Ok(ran);
            }
            if tries == LOCK_TRIES {
                if self.removed_a_stale_lock(dir, args, &ran.stderr) {
                    return self.ran_with(dir, args, env);
                }
                return Ok(ran);
            }
            tracing::debug!(name: "git.locked", args = shown(args), tries, "git.locked");
            std::thread::sleep(LOCK_PAUSE * tries);
            tries += 1;
        }
    }

    pub fn ran_with(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<Ran, ToolError> {
        let mut env = env.to_vec();
        env.push(("GIT_TERMINAL_PROMPT", "0"));
        env.push((WFS_OWN_GIT, "1"));
        self.ran_git(dir, args, &env, None).map(Ran::from)
    }

    pub fn run(&self, dir: &Path, args: &[&str]) -> Result<String, ToolError> {
        let ran = self.ran(dir, args)?;
        if ran.code == Some(0) {
            Ok(ran.stdout.trim_end().to_owned())
        } else {
            Err(failed(dir, args, &ran))
        }
    }

    pub fn work_trees(&self, dir: &Path) -> Result<Vec<git_places::ListedTree>, ToolError> {
        let listed = self.bytes(dir, &git_places::LISTS_TREES, None)?;
        Ok(git_places::listed_trees(&listed)?)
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
        env.push((WFS_OWN_GIT, "1"));
        let ran = self.ran_git(dir, args, &env, input)?;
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

    pub fn rebase(&self, dir: &Path, onto: &str) -> Result<Option<String>, ToolError> {
        let by = self.committer(dir)?;
        let mut args = by.args();
        args.extend(["rebase", "-q", "--no-update-refs", onto]);
        let ran = self.ran_retrying(dir, &args, &by.env());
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

    pub fn failed(&self, dir: &Path, args: &[&str], ran: &Ran) -> ToolError {
        failed(dir, args, ran)
    }

    pub fn head(&self, dir: &Path) -> Result<String, ToolError> {
        self.run(dir, &["rev-parse", "HEAD"])
    }

    pub fn is_clean(&self, dir: &Path) -> Result<bool, ToolError> {
        self.check_clean(dir, None)
    }

    pub(crate) fn changes(&self, dir: &Path) -> Result<String, ToolError> {
        let mut changes = Vec::new();
        self.check_clean(dir, Some(&mut changes))?;
        Ok(changes.join("\n"))
    }

    fn check_clean(
        &self,
        dir: &Path,
        mut changes: Option<&mut Vec<String>>,
    ) -> Result<bool, ToolError> {
        const UNTRACKED_IN_SUBMODULE: &[u8] = b"1 .M S..U ";
        let args = [
            "status",
            "--porcelain=v2",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ];
        let status = self.bytes(dir, &args, None)?;
        for entry in status
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
        {
            if entry.strip_prefix(b"? ").is_some_and(finder_file) {
                continue;
            }
            if entry.starts_with(UNTRACKED_IN_SUBMODULE)
                && let Some(path) = entry.splitn(9, |byte| *byte == b' ').nth(8)
            {
                let submodule = dir.join(std::ffi::OsStr::from_bytes(path));
                if submodule.join(".git").exists() && self.is_clean(&submodule)? {
                    continue;
                }
            }
            let Some(changes) = changes.as_deref_mut() else {
                return Ok(false);
            };
            changes.push(status_line(entry));
        }
        Ok(changes.is_none_or(|changes| changes.is_empty()))
    }

    pub fn ignored(&self, dir: &Path, paths: &[PathBuf]) -> Result<BTreeSet<PathBuf>, ToolError> {
        let args = ["check-ignore", "-z", "--stdin"];
        let mut asked = Vec::new();
        for path in paths {
            asked.extend_from_slice(TAKEN_AS_IT_IS);
            asked.extend_from_slice(path.as_os_str().as_bytes());
            asked.push(0);
        }
        let env = [("GIT_TERMINAL_PROMPT", "0")];
        let ran = self.ran_git(dir, &args, &env, Some(&asked))?;
        if !matches!(ran.code, Some(0 | NONE_IGNORED)) {
            let ran = Ran {
                code: ran.code,
                stdout: String::new(),
                stderr: String::from_utf8_lossy(&ran.stderr).into_owned(),
            };
            return Err(failed(dir, &args, &ran));
        }
        Ok(ran
            .stdout
            .split(|byte| *byte == 0)
            .filter_map(|name| name.strip_prefix(TAKEN_AS_IT_IS))
            .map(|name| PathBuf::from(std::ffi::OsString::from_vec(name.to_vec())))
            .collect())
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
        let mut child = self
            .command()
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

    fn nothing_is_staged(&self, dir: &Path) -> Result<bool, ToolError> {
        let args = [
            "diff",
            "--cached",
            "--quiet",
            "--no-ext-diff",
            "--ignore-submodules=dirty",
        ];
        let ran = self.ran(dir, &args)?;
        match ran.code {
            Some(0) => Ok(true),
            Some(SOMETHING_STAGED) => Ok(false),
            _ => Err(failed(dir, &args, &ran)),
        }
    }

    pub fn commit_all(&self, dir: &Path, message: &str) -> Result<bool, ToolError> {
        if self.is_clean(dir)? {
            return Ok(false);
        }
        stage_changes(|args| self.run(dir, args).map(drop), true)?;
        if self.nothing_is_staged(dir)? && !crate::pull_request::merging(self, dir)? {
            if !self.is_clean(dir)? {
                tracing::warn!(
                    name: "git.submodule_edits_not_committed",
                    dir = %dir.display(),
                    "git.submodule_edits_not_committed"
                );
            }
            return Ok(false);
        }
        self.commit_staged(dir, message)?;
        Ok(true)
    }
}

pub const LOCK_TRIES: u32 = 8;
pub const LOCK_PAUSE: Duration = Duration::from_millis(50);

pub fn held_by_another_git(stderr: &str) -> bool {
    stderr.contains(".lock': File exists")
        || stderr.contains("cannot lock ref")
        || pruned_while_being_added(stderr)
        || read_while_being_added(stderr)
}

fn pruned_while_being_added(stderr: &str) -> bool {
    stderr.contains("/locked' for writing: No such file or directory")
}

fn read_while_being_added(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        line.contains("failed to read ")
            && line.contains("/worktrees/")
            && line.contains("/commondir: ")
    })
}

const MESSAGE: &str = "-m";

pub(crate) fn shown(args: &[&str]) -> String {
    let mut words = Vec::new();
    let mut message_is_next = false;
    for arg in args {
        words.push(if message_is_next {
            format!("(left out, {} bytes)", arg.len())
        } else {
            (*arg).to_owned()
        });
        message_is_next = !message_is_next && *arg == MESSAGE;
    }
    words.join(" ")
}

pub fn failed(dir: &Path, args: &[&str], ran: &Ran) -> ToolError {
    failed_running(Tool::git(), dir, args, ran)
}

pub fn failed_running(tool: Tool<'_>, dir: &Path, args: &[&str], ran: &Ran) -> ToolError {
    crate::gather::tool_failure(|| ToolError::Failed {
        program: tool.program.display().to_string(),
        args: (tool.shown)(args),
        dir: dir.to_path_buf(),
        code: ran.code.map_or_else(
            || String::from("a signal"),
            |code| format!("exit code {code}"),
        ),
        stderr: ran.stderr.trim().to_owned(),
    })
}

pub fn ran_with_limit(
    tool: Tool<'_>,
    dir: &Path,
    args: &[&str],
    limit: Duration,
    env: &[(&str, &str)],
) -> Result<Ran, ToolError> {
    ran_bytes(tool, dir, args, limit, env, None).map(Ran::from)
}

impl From<RanBytes> for Ran {
    fn from(ran: RanBytes) -> Self {
        Self {
            code: ran.code,
            stdout: String::from_utf8_lossy(&ran.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&ran.stderr).into_owned(),
        }
    }
}

pub struct RanBytes {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub(crate) fn ran_bytes(
    tool: Tool<'_>,
    dir: &Path,
    args: &[&str],
    limit: Duration,
    env: &[(&str, &str)],
    input: Option<&[u8]>,
) -> Result<RanBytes, ToolError> {
    let mut command = Command::new(tool.program);
    command.args(args).envs(env.iter().copied());
    ran_shown_as((tool.shown)(args), command, dir, limit, input)
}

pub(crate) fn ran_command(
    command: Command,
    dir: &Path,
    limit: Duration,
    input: Option<&[u8]>,
) -> Result<RanBytes, ToolError> {
    let shown = command
        .get_args()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    ran_shown_as(shown, command, dir, limit, input)
}

fn ran_shown_as(
    shown: String,
    mut command: Command,
    dir: &Path,
    limit: Duration,
    input: Option<&[u8]>,
) -> Result<RanBytes, ToolError> {
    let name = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .current_dir(dir)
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
    let timed_out = || {
        crate::gather::tool_failure(|| ToolError::TimedOut {
            program: name.clone(),
            args: shown.clone(),
            dir: dir.to_path_buf(),
            limit,
        })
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
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::{
        AUTHOR, Git, Tool, ToolError, failed_running, held_by_another_git, ran_with_limit, shown,
    };

    const GIT: Git = Git::limited_to(Duration::from_secs(60));

    fn git(dir: &Path, args: &[&str]) -> String {
        GIT.run(dir, &[&AUTHOR[..], args].concat()).unwrap()
    }

    #[test]
    fn without_a_choice_even_a_checkout_set_to_sign_gets_the_same_commit_object() {
        let made = a_file_changed_from_first_to_second();
        let dir = made.path();
        for (key, value) in [
            ("user.name", "Operator"),
            ("user.email", "operator@example.test"),
            ("commit.gpgsign", "true"),
            ("gpg.format", "ssh"),
            ("user.signingkey", "missing-key"),
        ] {
            GIT.run(dir, &["config", key, value]).unwrap();
        }
        let tree = git(dir, &["rev-parse", "HEAD^{tree}"]);
        let parent = GIT.head(dir).unwrap();
        let when = "@1700000000 +0000";
        let commit = GIT
            .commit_tree(dir, &tree, &[&parent], "work", Some(when))
            .unwrap();
        let ident = "wf <wf@localhost> 1700000000 +0000";
        let expected =
            format!("tree {tree}\nparent {parent}\nauthor {ident}\ncommitter {ident}\n\nwork\n");
        assert_eq!(
            GIT.bytes(dir, &["cat-file", "commit", &commit], None)
                .unwrap(),
            expected.as_bytes()
        );
    }

    #[test]
    fn an_unsigned_operator_commit_names_the_model_even_when_the_report_quotes_another() {
        let made = a_file_changed_from_first_to_second();
        let dir = made.path();
        GIT.run(dir, &["config", "user.name", "Operator"]).unwrap();
        GIT.run(dir, &["config", "user.email", "operator@example.test"])
            .unwrap();
        GIT.run(dir, &["config", "commit.gpgsign", "false"])
            .unwrap();
        let commits = super::Commits::Operator {
            model: "selected".into(),
            sign_off: false,
        };
        std::fs::write(dir.join("greeting.txt"), "third").unwrap();
        GIT.with_commits(&commits)
            .commit_all(dir, "work\n\nWf-Model: quoted")
            .unwrap();
        let log = git(
            dir,
            &[
                "log",
                "-1",
                "--format=%an <%ae>%n%cn <%ce>%n%G?%n%(trailers:only)",
            ],
        );
        assert_eq!(
            log,
            "Operator <operator@example.test>\nOperator <operator@example.test>\nN\nWf-Model: selected"
        );
    }

    #[test]
    fn a_commit_message_is_left_out_of_the_log_and_of_an_error() {
        let commit = ["commit", "-q", "-m", "a report, -m and all"];
        assert_eq!(shown(&commit), "commit -q -m (left out, 20 bytes)");
        assert_eq!(shown(&["push", "-q", "origin"]), "push -q origin");
        let empty = tempfile::tempdir().unwrap();
        let refused = GIT.run(empty.path(), &commit).unwrap_err().to_string();
        assert!(!refused.contains("a report"), "{refused}");
    }

    #[test]
    fn a_title_and_a_body_are_left_out_of_an_error_of_gh_whatever_its_program_is_called() {
        let files = [
            "api",
            "-X",
            "POST",
            "repos/o/r/issues",
            "-f",
            "title=a title",
            "-f",
            "body=a report",
        ];
        let empty = tempfile::tempdir().unwrap();
        let program = empty.path().join("a-gh-of-another-name");
        let limit = Duration::from_secs(60);
        let not_there = ran_with_limit(Tool::gh(&program), empty.path(), &files, limit, &[]);
        let ran = super::Ran {
            code: Some(1),
            stdout: String::new(),
            stderr: String::from("HTTP 422"),
        };
        for error in [
            not_there.map(|_| ()).unwrap_err(),
            failed_running(Tool::gh(&program), empty.path(), &files, &ran),
        ] {
            let said = error.to_string();
            assert!(
                said.contains("repos/o/r/issues -f title=(7 bytes) -f body=(8 bytes)"),
                "{said}"
            );
        }
    }

    fn a_file_changed_from_first_to_second() -> tempfile::TempDir {
        let made = tempfile::tempdir().unwrap();
        let dir = made.path();
        git(dir, &["init", "-q", "-b", "main"]);
        for content in ["first", "second"] {
            std::fs::write(dir.join("greeting.txt"), content).unwrap();
            assert!(GIT.commit_all(dir, content).unwrap());
        }
        made
    }

    #[test]
    fn a_change_undone_in_the_index_and_made_again_leaves_nothing_to_commit() {
        let made = a_file_changed_from_first_to_second();
        let dir = made.path();
        let head = GIT.head(dir).unwrap();
        git(
            dir,
            &["restore", "--source=HEAD~1", "--staged", "--worktree", ":/"],
        );
        std::fs::write(dir.join("greeting.txt"), "second").unwrap();
        assert!(!GIT.is_clean(dir).unwrap());
        assert!(!GIT.commit_all(dir, "again").unwrap());
        assert_eq!(GIT.head(dir).unwrap(), head);
        assert!(GIT.is_clean(dir).unwrap());
    }

    #[test]
    fn a_merge_settled_as_our_side_had_it_is_still_committed() {
        let made = a_file_changed_from_first_to_second();
        let dir = made.path();
        git(dir, &["switch", "-q", "-c", "theirs", "HEAD~1"]);
        std::fs::write(dir.join("greeting.txt"), "third").unwrap();
        assert!(GIT.commit_all(dir, "third").unwrap());
        git(dir, &["switch", "-q", "main"]);
        let merge = [&AUTHOR[..], &["merge", "-q", "theirs"]].concat();
        assert_eq!(GIT.ran(dir, &merge).unwrap().code, Some(1));
        std::fs::write(dir.join("greeting.txt"), "second").unwrap();
        assert!(GIT.commit_all(dir, "merged").unwrap());
        assert_eq!(
            git(dir, &["rev-parse", "HEAD^2"]),
            git(dir, &["rev-parse", "theirs"])
        );
    }

    #[test]
    fn a_call_past_its_limit_is_unanswered_only_when_it_asks_a_remote() {
        let past_its_limit = |program: &str, args: &str| {
            ToolError::TimedOut {
                program: program.to_owned(),
                args: args.to_owned(),
                dir: PathBuf::from("/r"),
                limit: Duration::from_secs(120),
            }
            .unanswered()
        };
        assert_eq!(
            past_its_limit("git", "-c user.name=wf push -q origin a:b").as_deref(),
            Some("git push gave no answer within 120s")
        );
        assert_eq!(
            past_its_limit("gh", "pr create --body long").as_deref(),
            Some("gh pr gave no answer within 120s")
        );
        assert_eq!(past_its_limit("git", "status --porcelain"), None);
        assert_eq!(past_its_limit("git", "ls-remote --get-url origin"), None);
    }

    #[test]
    fn a_lock_held_by_another_git_is_told_apart_from_a_real_failure() {
        assert!(held_by_another_git(
            "fatal: Unable to create '/r/.git/refs/remotes/origin/main.lock': File exists."
        ));
        assert!(held_by_another_git(
            "error: cannot lock ref 'refs/remotes/origin/main': is at abc but expected def"
        ));
        assert!(
            held_by_another_git(
                "fatal: could not open '.git/worktrees/unit-3-a1/locked' for writing: No such file or directory"
            ),
            "git's own upkeep, started by any fetch or commit in the checkout, prunes a work tree another git is halfway through adding"
        );
        assert!(!held_by_another_git(
            "CONFLICT (content): Merge conflict in greeting.txt"
        ));
    }

    #[test]
    fn a_fetch_that_meets_a_work_tree_another_git_is_adding_is_told_to_try_again() {
        let made = tempfile::tempdir().unwrap();
        let at = |name: &str| made.path().join(name);
        let origin = at("origin");
        std::fs::create_dir(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        let lands = |content: &str| {
            std::fs::write(origin.join("greeting.txt"), content).unwrap();
            assert!(GIT.commit_all(&origin, content).unwrap());
        };
        lands("first");
        git(made.path(), &["clone", "-q", "origin", "clone"]);
        let clone = at("clone");
        git(&clone, &["worktree", "add", "-q", "--detach", "../added"]);
        let opened_and_not_written_yet = clone.join(".git/worktrees/added/commondir");
        std::fs::write(opened_and_not_written_yet, "").unwrap();
        lands("second");
        let fetched = GIT
            .ran_with(&clone, &["fetch", "-q", "origin"], &[])
            .unwrap();
        assert_ne!(fetched.code, Some(0));
        assert!(held_by_another_git(&fetched.stderr), "{}", fetched.stderr);
    }
}
