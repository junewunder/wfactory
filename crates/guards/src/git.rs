use std::ffi::OsStr;
use std::io::{Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};

const PLAINLY: [&str; 10] = [
    "--no-pager",
    "--no-optional-locks",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "i18n.commitEncoding=UTF-8",
    "-c",
    "i18n.logOutputEncoding=UTF-8",
];

pub struct Git<'a> {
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
        Git { folder, command }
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
        Ok(self)
    }

    pub fn answers_into(mut self, file: std::fs::File) -> anyhow::Result<()> {
        self.command.stdout(file);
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

    fn asked(&self) -> String {
        self.command
            .get_args()
            .skip(PLAINLY.len())
            .map(OsStr::to_string_lossy)
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn ran(mut self) -> anyhow::Result<(Option<i32>, Vec<u8>, String)> {
        let asked = self.asked();
        let output = self
            .command
            .output()
            .with_context(|| format!("cannot run git {asked} in {}", self.folder.display()))?;
        let code = output.status.code();
        tracing::debug!(name: "git.run", args = asked, dir = %self.folder.display(), code, "git.run");
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Ok((code, output.stdout, stderr))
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
    let answer = Git::new(folder, &["rev-parse", "--path-format=absolute", which])
        .bytes()
        .with_context(|| format!("{} is in no git repository", folder.display()))?;
    Ok(path_of(answer.strip_suffix(b"\n").unwrap_or(&answer)))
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
