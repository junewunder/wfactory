use std::path::Path;
use std::process::Command;

use anyhow::Context;
use serde::Serialize;
use store::Store;
use tracker::{LatestCheck, Tracker};

use crate::output::Render;

pub const UPSTREAM: &str = "@{upstream}";
pub const HEAD: &str = "HEAD";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChecksAt {
    pub asked: String,
    pub commit: String,
    pub checks: Vec<LatestCheck>,
}

impl ChecksAt {
    pub fn check(&self, name: &str) -> Option<&LatestCheck> {
        self.checks.iter().find(|latest| latest.check == name)
    }

    pub fn at_this_commit(&self, name: &str) -> Option<&LatestCheck> {
        self.check(name).filter(|latest| latest.commits_back == 0)
    }
}

pub fn checks_at(store: &mut Store, root: &Path, rev: &str) -> anyhow::Result<ChecksAt> {
    let commit = resolve(root, rev)?.with_context(|| {
        format!(
            "{rev:?} does not resolve to a commit in {}: name a branch, tag or commit id that git rev-parse finds there",
            root.display()
        )
    })?;
    let listed = git(root, &["rev-list", "--topo-order", &commit])?;
    let checks = Tracker::new(store).latest_checks(listed.lines())?;
    Ok(ChecksAt {
        asked: rev.to_owned(),
        commit,
        checks,
    })
}

pub fn default_at(root: &Path, factory_branch: Option<&str>) -> anyhow::Result<String> {
    if let Some(branch) = factory_branch {
        return Ok(branch.to_owned());
    }
    Ok(String::from(match resolve(root, UPSTREAM)? {
        Some(_) => UPSTREAM,
        None => HEAD,
    }))
}

fn resolve(root: &Path, rev: &str) -> anyhow::Result<Option<String>> {
    let output = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"))
        .current_dir(root)
        .output()
        .with_context(|| format!("cannot run git in {}", root.display()))?;
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((output.status.success() && !commit.is_empty()).then_some(commit))
}

fn git(root: &Path, args: &[&str]) -> anyhow::Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .with_context(|| format!("cannot run git in {}", root.display()))?;
    if !output.status.success() {
        anyhow::bail!(
            "git {} in {} failed: {}",
            args.join(" "),
            root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

impl Render for ChecksAt {
    fn human(&self) -> String {
        let at = short(&self.commit);
        if self.checks.is_empty() {
            return format!(
                "No check has a verdict at {at} ({}) or any commit before it.",
                self.asked
            );
        }
        let mut text = format!("Checks at {at} ({}):\n", self.asked);
        for latest in &self.checks {
            let ran_on = match latest.commits_back {
                0 => String::from("on this commit"),
                1 => format!("on {}, 1 commit before, none since", short(&latest.commit)),
                back => format!(
                    "on {}, {back} commits before, none since",
                    short(&latest.commit)
                ),
            };
            text.push_str(&format!(
                "  {}: {} {ran_on} (task {}, attempt {})\n",
                latest.check,
                latest.verdict.name(),
                latest.task,
                latest.attempt
            ));
        }
        text
    }
}
