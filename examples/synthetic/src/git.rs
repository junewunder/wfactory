use std::path::Path;
use std::process::{Command, Output};

use anyhow::{Context, ensure};

pub fn ran(dir: &Path, args: &[&str]) -> anyhow::Result<Output> {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .with_context(|| format!("cannot run git {}", args.join(" ")))
}

pub fn said(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let output = ran(dir, args)?;
    ensure!(
        output.status.success(),
        "git {} in {} failed: {}",
        args.join(" "),
        dir.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}
