use std::io::{Seek, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};

use anyhow::{Context, bail};

pub fn answer(folder: &Path, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    run(folder, args, Stdio::null())
}

pub fn answer_about(folder: &Path, args: &[&str], paths: &[&[u8]]) -> anyhow::Result<Vec<u8>> {
    let mut asked = tempfile::tempfile().context("cannot make a file for git to read")?;
    let mut lines = paths.join(&0);
    lines.push(0);
    asked.write_all(&lines)?;
    asked.rewind()?;
    run(folder, args, asked.into())
}

pub fn ignored(folder: &Path, path: &str) -> Option<bool> {
    let output = git(folder, &["check-ignore", "-q", "--", path], Stdio::null()).ok()?;
    match output.status.code()? {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

fn git(folder: &Path, args: &[&str], asked: Stdio) -> anyhow::Result<Output> {
    let mut command = Command::new("git");
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    command
        .args([
            "--no-pager",
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .current_dir(folder)
        .env("LC_ALL", "C")
        .stdin(asked)
        .output()
        .with_context(|| format!("cannot run git in {}", folder.display()))
}

fn run(folder: &Path, args: &[&str], asked: Stdio) -> anyhow::Result<Vec<u8>> {
    let output = git(folder, args, asked)?;
    if !output.status.success() {
        bail!(
            "git {} failed in {}: {}",
            args.join(" "),
            folder.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}
