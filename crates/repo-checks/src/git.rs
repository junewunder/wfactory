use std::io::{Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};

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

fn run(folder: &Path, args: &[&str], asked: Stdio) -> anyhow::Result<Vec<u8>> {
    let mut command = Command::new("git");
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    let output = command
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
        .with_context(|| format!("cannot run git in {}", folder.display()))?;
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
