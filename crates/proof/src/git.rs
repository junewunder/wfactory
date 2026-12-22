use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};

pub const POINTS_GIT_ELSEWHERE: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

const PLAIN: [&str; 8] = [
    "--no-optional-locks",
    "--literal-pathspecs",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "submodule.recurse=false",
];

const NOT_REACHED_BY_THE_TERMINALS_SIGNALS: i32 = 0;

pub fn bytes(dir: &Path, args: &[&str], paths: &[OsString]) -> anyhow::Result<Vec<u8>> {
    let mut command = Command::new("git");
    for variable in POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    command
        .args(PLAIN)
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .process_group(NOT_REACHED_BY_THE_TERMINALS_SIGNALS);
    if !paths.is_empty() {
        command.arg("--").args(paths);
    }
    let shown = args.join(" ");
    let output = command
        .output()
        .with_context(|| format!("cannot run git {shown} in {}", dir.display()))?;
    tracing::debug!(name: "git.run", args = shown, dir = %dir.display(), code = output.status.code(), "git.run");
    if !output.status.success() {
        bail!(
            "git {shown} in {} failed with {}: {}",
            dir.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

pub fn done(dir: &Path, args: &[&str], paths: &[OsString]) -> anyhow::Result<()> {
    bytes(dir, args, paths).map(|_| ())
}

pub fn line(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let answer = bytes(dir, args, &[])?;
    Ok(String::from_utf8_lossy(&answer).trim_end().to_owned())
}

pub fn path(dir: &Path, args: &[&str]) -> anyhow::Result<PathBuf> {
    let answer = bytes(dir, args, &[])?;
    let path = answer.strip_suffix(b"\n").unwrap_or(&answer);
    Ok(PathBuf::from(OsStr::from_bytes(path)))
}

pub fn fields(answer: &[u8]) -> impl Iterator<Item = &OsStr> {
    answer
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
        .map(OsStr::from_bytes)
}

pub fn commit(dir: &Path, revision: &str) -> anyhow::Result<String> {
    line(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
    )
    .with_context(|| {
        format!("{revision:?} names no commit here: give a branch, tag or commit id, and fetch it first if only the remote has it")
    })
}

pub fn status(top: &Path) -> anyhow::Result<String> {
    line(
        top,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )
}

pub fn head_names(top: &Path) -> anyhow::Result<String> {
    line(top, &["rev-parse", "--symbolic-full-name", "HEAD"])
}
