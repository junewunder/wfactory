#[cfg(test)]
pub mod answers;

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Instant;

use anyhow::{Context, bail};
use git_places::ListedTree;
use wf::report::shell::Ran;
use wf::report::shell::git::{AsksGit, GitCall, what_git_would_do_asking};
use wf::without_a_sign_in;

const PLAINLY: &[&str] = &[
    "--no-pager",
    "--no-optional-locks",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "log.showSignature=false",
    "-c",
    "i18n.commitEncoding=UTF-8",
    "-c",
    "i18n.logOutputEncoding=UTF-8",
];

const BYTES_HANDED_OVER_AT_ONCE: usize = 64 * 1024;
const HANDED_OVER_AHEAD: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HowFar {
    ToTheEnd,
    UntilTheTimeWasUp,
}

#[cfg(not(test))]
const ASKS_GIT: AsksGit = Command::output;
#[cfg(test)]
const ASKS_GIT: AsksGit = answers::asks_git;

pub fn what_git_would_do(ran: &Ran, folder: &Path) -> anyhow::Result<Option<GitCall>> {
    what_git_would_do_asking(ASKS_GIT, ran, folder)
}

pub struct Git<'a> {
    asks: AsksGit,
    folder: &'a Path,
    command: Command,
}

impl<'a> Git<'a> {
    pub fn new(folder: &'a Path, args: &[&str]) -> Git<'a> {
        let mut command = Command::new("git");
        for variable in proof::POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        command
            .args(PLAINLY)
            .args(args)
            .current_dir(folder)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null());
        Git {
            asks: ASKS_GIT,
            folder,
            command,
        }
    }

    pub fn path(mut self, path: &Path) -> Git<'a> {
        self.command.arg("--").arg(path);
        self
    }

    pub fn paths(mut self, paths: impl Iterator<Item = PathBuf>) -> Git<'a> {
        self.command.arg("--").args(paths);
        self
    }

    pub fn env(mut self, name: &str, value: impl AsRef<OsStr>) -> Git<'a> {
        self.command.env(name, value);
        self
    }

    pub fn told(mut self, input: &[u8]) -> anyhow::Result<Git<'a>> {
        let mut file = tempfile::tempfile().context("cannot make a file for git to read")?;
        file.write_all(input)?;
        file.rewind()?;
        self.command.stdin(file);
        self.asks = Command::output;
        Ok(self)
    }

    pub fn answers_into(mut self, file: std::fs::File) -> anyhow::Result<()> {
        self.command.stdout(file);
        self.asks = Command::output;
        self.bytes().map(|_| ())
    }

    pub fn bytes(self) -> anyhow::Result<Vec<u8>> {
        let asked = self.asked();
        let folder = self.folder.display().to_string();
        let (code, stdout, stderr) = self.ran()?;
        if code != Some(0) {
            bail!("git {asked} in {folder} failed: {stderr}");
        }
        Ok(stdout)
    }

    pub fn text(self) -> anyhow::Result<String> {
        Ok(String::from_utf8_lossy(&self.bytes()?).trim().to_owned())
    }

    pub fn bytes_or_none_at_exit_1(self) -> anyhow::Result<Option<Vec<u8>>> {
        let asked = self.asked();
        let folder = self.folder.display().to_string();
        match self.ran()? {
            (Some(0), stdout, _) => Ok(Some(stdout)),
            (Some(1), ..) => Ok(None),
            (_, _, stderr) => bail!("git {asked} in {folder} failed: {stderr}"),
        }
    }

    pub fn each_line(
        self,
        until: Option<Instant>,
        mut take: impl FnMut(&[u8]),
    ) -> anyhow::Result<HowFar> {
        #[cfg(test)]
        if until.is_none() {
            return answers::each_line(self, &mut take);
        }
        self.each_line_as_git_says_it(until, &mut take)
    }

    fn each_line_as_git_says_it(
        mut self,
        until: Option<Instant>,
        mut take: &mut impl FnMut(&[u8]),
    ) -> anyhow::Result<HowFar> {
        let asked = self.asked();
        let folder = self.folder.display().to_string();
        let mut said = tempfile::tempfile().context("cannot make a file for git's errors")?;
        let mut child = self
            .command
            .stdout(Stdio::piped())
            .stderr(said.try_clone()?)
            .spawn()
            .with_context(|| format!("cannot run git {asked} in {folder}"))?;
        let answer = child.stdout.take().context("git has no output to read")?;
        let how_far = each_line_of(handed_over(answer)?, until, &mut take);
        if how_far == HowFar::UntilTheTimeWasUp {
            child.kill()?;
        }
        let code = child.wait()?.code();
        tracing::debug!(name: "git.run", args = asked, dir = folder, code, "git.run");
        if how_far == HowFar::ToTheEnd && code != Some(0) {
            let mut stderr = String::new();
            said.rewind()?;
            said.read_to_string(&mut stderr)?;
            bail!("git {asked} in {folder} failed: {}", stderr.trim());
        }
        Ok(how_far)
    }

    fn asked(&self) -> String {
        self.command
            .get_args()
            .skip(PLAINLY.len())
            .map(|arg| without_a_sign_in(&arg.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn ran(mut self) -> anyhow::Result<(Option<i32>, Vec<u8>, String)> {
        let asked = self.asked();
        let output = (self.asks)(&mut self.command)
            .with_context(|| format!("cannot run git {asked} in {}", self.folder.display()))?;
        let code = output.status.code();
        tracing::debug!(name: "git.run", args = asked, dir = %self.folder.display(), code, "git.run");
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Ok((code, output.stdout, stderr))
    }
}

fn handed_over(answer: impl Read + Send + 'static) -> anyhow::Result<Receiver<Vec<u8>>> {
    let (sender, blocks) = mpsc::sync_channel(HANDED_OVER_AHEAD);
    std::thread::Builder::new()
        .name(String::from("git's answer"))
        .spawn(move || {
            let mut answer = BufReader::new(answer);
            loop {
                let mut block = Vec::new();
                while block.len() < BYTES_HANDED_OVER_AT_ONCE
                    && answer
                        .read_until(b'\n', &mut block)
                        .is_ok_and(|read| read > 0)
                {}
                if block.is_empty() || sender.send(block).is_err() {
                    return;
                }
            }
        })
        .context("cannot start the thread that reads git's answer")?;
    Ok(blocks)
}

fn each_line_of(
    blocks: Receiver<Vec<u8>>,
    until: Option<Instant>,
    take: &mut impl FnMut(&[u8]),
) -> HowFar {
    let is_up = || until.is_some_and(|until| os::call_began() >= until);
    loop {
        let block = match until {
            Some(until) => blocks.recv_timeout(until.saturating_duration_since(os::call_began())),
            None => blocks.recv().map_err(RecvTimeoutError::from),
        };
        let block = match block {
            Ok(block) => block,
            Err(RecvTimeoutError::Disconnected) => return HowFar::ToTheEnd,
            Err(RecvTimeoutError::Timeout) => return HowFar::UntilTheTimeWasUp,
        };
        for line in block.split_inclusive(|byte| *byte == b'\n') {
            if is_up() {
                return HowFar::UntilTheTimeWasUp;
            }
            take(line.strip_suffix(b"\n").unwrap_or(line));
        }
    }
}

pub fn fields(answer: &[u8]) -> impl Iterator<Item = &[u8]> {
    answer
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
}

pub fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(bytes))
}

pub fn git_folder_of(folder: &Path, which: &str) -> anyhow::Result<PathBuf> {
    let answer = Git::new(folder, &git_places::absolute(&[which]))
        .bytes()
        .with_context(|| format!("{} is in no git repository", folder.display()))?;
    Ok(path_of(answer.strip_suffix(b"\n").unwrap_or(&answer)))
}

pub fn shared_folder_of(folder: &Path) -> anyhow::Result<PathBuf> {
    git_folder_of(folder, "--git-common-dir")
}

pub fn is_an_unclear_list(error: &anyhow::Error) -> bool {
    error.is::<git_places::UnclearTrees>()
}

pub fn trees_of(folder: &Path) -> anyhow::Result<Vec<ListedTree>> {
    let listed = Git::new(folder, &git_places::LISTS_TREES).bytes()?;
    Ok(git_places::listed_trees(&listed)?)
}

pub fn top_or_git_folder_of(folder: &Path) -> anyhow::Result<PathBuf> {
    top_of(folder).or_else(|_| git_folder_of(folder, "--git-dir"))
}

pub fn top_of(folder: &Path) -> anyhow::Result<PathBuf> {
    let answer = Git::new(folder, &["rev-parse", "--show-toplevel"])
        .bytes()
        .with_context(|| format!("{} is in no git checkout", folder.display()))?;
    Ok(path_of(answer.strip_suffix(b"\n").unwrap_or(&answer)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub fn write_settings(checkout: &Path, settings: &[(&str, &str)]) {
    let text: String = settings
        .iter()
        .map(|(key, value)| {
            let (section, name) = key.split_once('.').unwrap();
            format!("[{section}]\n\t{name} = \"{value}\"\n")
        })
        .collect();
    let config = checkout.join(".git/config");
    let mut config = std::fs::File::options().append(true).open(config).unwrap();
    config.write_all(text.as_bytes()).unwrap();
}

#[cfg(test)]
pub struct MadeFolder {
    path: PathBuf,
    _removed_with_this: Option<tempfile::TempDir>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
impl MadeFolder {
    pub fn copy_of(
        made_once: &test_services::MadeOnce,
        make: impl FnOnce(MadeFolder),
    ) -> MadeFolder {
        let copy = tempfile::tempdir().unwrap();
        made_once
            .put_in(copy.path(), |folder| {
                make(MadeFolder {
                    path: folder.to_path_buf(),
                    _removed_with_this: None,
                });
            })
            .unwrap();
        MadeFolder {
            path: copy.path().to_path_buf(),
            _removed_with_this: Some(copy),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}
