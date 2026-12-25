use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};
use jiff::Timestamp;
use machines::own_build::Event;

use super::needed::release_in;
use super::{Held, Placed, Stamp, folder};
use crate::install::Install;

pub const COMMAND: &str = "build-itself";
pub(super) const TAG_ENV: &str = "WF_OWN_BUILD";
const TREE: &str = "tree";
const TARGET: &str = "target";
const ANSWERS_WITHIN: Duration = Duration::from_secs(60);

struct Candidate {
    file: tempfile::TempPath,
    build: os::Build,
}

pub fn build_itself(
    install: &Install,
    main: &Path,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
) -> anyhow::Result<()> {
    let tag = std::env::var(TAG_ENV).with_context(|| {
        format!("{COMMAND} is run by the job a tool server starts, not by hand")
    })?;
    let superseded = || format!("the state directory records no build under way as {tag}");
    let commit = Held::take(state_dir)?
        .builds_as(&tag)
        .with_context(superseded)?
        .commit
        .clone();
    let release = release_in(install, main);
    let before = Stamp::of(&release);
    let made = make(install, main, state_dir, &commit, &release, clock());
    let mut held = Held::take(state_dir)?;
    held.builds_as(&tag).with_context(superseded)?;
    let candidate = match made {
        Ok(candidate) => candidate,
        Err(error) => {
            held.fails(&format!("{error:#}"), clock())?;
            return Err(error);
        }
    };
    if Stamp::of(&release) != before {
        return held.moves(
            Event::Lapse,
            "another build was put in its place while this one ran",
        );
    }
    if let Err(error) = candidate.file.persist(&release) {
        let why = format!("cannot put the build at {}: {error}", release.display());
        held.fails(&why, clock())?;
        bail!(why);
    }
    let stamp = Stamp::of(&release)
        .with_context(|| format!("the build just put at {} is gone", release.display()))?;
    held.record.placed = Some(Placed {
        path: release,
        build: candidate.build.hex().to_owned(),
        commit,
        stamp,
    });
    held.moves(Event::Answered, "it opened the state and answered")
}

fn make(
    install: &Install,
    main: &Path,
    state_dir: &Path,
    commit: &str,
    release: &Path,
    now: Timestamp,
) -> anyhow::Result<Candidate> {
    let tree = check_out(main, state_dir, commit)?;
    let target = folder(state_dir).join(TARGET);
    let words = install.build_words();
    let built = Command::new(&words[0])
        .args(&words[1..])
        .arg("--target-dir")
        .arg(&target)
        .current_dir(&tree)
        .stdin(Stdio::null())
        .status()
        .with_context(|| format!("cannot run {}", words[0]))?;
    if !built.success() {
        bail!("`{}` ended with {built}", words.join(" "));
    }
    let beside = release
        .parent()
        .context("the factory's build needs a folder")?;
    std::fs::create_dir_all(beside)
        .with_context(|| format!("cannot create {}", beside.display()))?;
    let file = tempfile::Builder::new()
        .prefix(&format!(".{}.wf-new-", install.bin))
        .tempfile_in(beside)?
        .into_temp_path();
    let made = target.join("release").join(&install.bin);
    std::fs::copy(&made, &file)
        .with_context(|| format!("cannot copy {} to {}", made.display(), beside.display()))?;
    let build = os::Build::of_file(&file)?;
    crate::takeover::answers(&file, state_dir, ANSWERS_WITHIN, now)
        .map_err(|why| anyhow::anyhow!("it was built, and cannot serve this state: {why}"))?;
    Ok(Candidate { file, build })
}

fn check_out(main: &Path, state_dir: &Path, commit: &str) -> anyhow::Result<PathBuf> {
    let tree = folder(state_dir).join(TREE);
    let _trees = lane::hold_trees(state_dir)?;
    if tree.join(".git").is_file()
        && git(&tree, &["checkout", "-q", "--detach", "--force", commit]).is_ok()
    {
        git(&tree, &["clean", "-fdq"])?;
        return Ok(tree);
    }
    if tree.exists() {
        std::fs::remove_dir_all(&tree)
            .with_context(|| format!("cannot remove {}", tree.display()))?;
    }
    git(main, &["worktree", "prune"])?;
    let shown = tree.to_string_lossy();
    git(main, &["worktree", "add", "-q", "--detach", &shown, commit])?;
    Ok(tree)
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let ran = Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run git in {}", dir.display()))?;
    if !ran.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&ran.stderr).trim()
        );
    }
    Ok(())
}
