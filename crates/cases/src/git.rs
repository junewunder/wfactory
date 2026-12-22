use std::path::Path;
use std::process::{Command, Output, Stdio};

use anyhow::{Context, bail};

const POINTS_GIT_ELSEWHERE: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

const BRANCH: &str = "main";

fn ran(dir: &Path, args: &[&str]) -> anyhow::Result<Output> {
    let mut command = Command::new("git");
    for variable in POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run git {} in {}", args.join(" "), dir.display()))
}

fn answer(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let output = ran(dir, args)?;
    if !output.status.success() {
        return Err(failed(dir, args, &output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn holds(dir: &Path, args: &[&str]) -> anyhow::Result<bool> {
    let output = ran(dir, args)?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(failed(dir, args, &output)),
    }
}

fn failed(dir: &Path, args: &[&str], output: &Output) -> anyhow::Error {
    anyhow::anyhow!(
        "git {} in {} failed with {}: {}",
        args.join(" "),
        dir.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

pub(crate) fn commit_named(root: &Path, revision: &str) -> anyhow::Result<String> {
    let commit = format!("{revision}^{{commit}}");
    answer(
        root,
        &["rev-parse", "--verify", "--end-of-options", &commit],
    )
    .with_context(|| {
        format!("{revision:?} names no commit in {}: give a branch, tag or commit id, and fetch it first if only the remote has it", root.display())
    })
}

pub(crate) fn publish_to_an_origin_of_its_own(repo: &Path, origin: &Path) -> anyhow::Result<()> {
    let format = answer(repo, &["rev-parse", "--show-object-format"])?;
    let shown = origin.to_string_lossy();
    answer(
        repo,
        &[
            "init",
            "-q",
            "--bare",
            "--template=",
            &format!("--initial-branch={BRANCH}"),
            &format!("--object-format={format}"),
            &shown,
        ],
    )?;
    answer(repo, &["remote", "add", "origin", &shown])?;
    answer(
        repo,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "push",
            "-q",
            "--set-upstream",
            "origin",
            BRANCH,
        ],
    )?;
    Ok(())
}

pub(crate) fn can_read(dir: &Path, object: &str) -> anyhow::Result<bool> {
    holds(dir, &["cat-file", "-e", object])
}

pub(crate) fn refuse_missing(root: &Path, what: &str, commit: &str) -> anyhow::Result<()> {
    if !can_read(root, commit)? {
        bail!(
            "git has no commit {commit} in {}, its {what}: fetch it first",
            root.display()
        );
    }
    let kind = answer(root, &["cat-file", "-t", commit])?;
    if kind != "commit" {
        bail!("its {what} {commit} is a {kind}, not a commit");
    }
    Ok(())
}

pub(crate) fn adds_no_work(root: &Path, base: &str, head: &str) -> anyhow::Result<bool> {
    holds(root, &["diff", "--quiet", &format!("{base}...{head}")])
}

pub(crate) fn make_repository_of_its_own(
    root: &Path,
    repo: &Path,
    base: &str,
) -> anyhow::Result<()> {
    let format = answer(root, &["rev-parse", "--show-object-format"])?;
    std::fs::create_dir_all(repo).with_context(|| format!("cannot create {}", repo.display()))?;
    answer(
        repo,
        &[
            "init",
            "-q",
            "--template=",
            &format!("--object-format={format}"),
        ],
    )?;
    let from = root.to_string_lossy();
    answer(
        repo,
        &[
            "-c",
            "protocol.version=2",
            "fetch",
            "-q",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-auto-maintenance",
            "--no-recurse-submodules",
            &from,
            base,
        ],
    )?;
    answer(
        repo,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "checkout",
            "-q",
            "-B",
            BRANCH,
            base,
        ],
    )?;
    Ok(())
}
