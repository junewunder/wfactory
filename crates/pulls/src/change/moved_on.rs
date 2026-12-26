use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Context;
use lane::{DEFAULT_GIT_LIMIT, Git};
use serde::Serialize;

use crate::body::WrittenFor;
use crate::change::local::{FETCH, between, remote_of};
use crate::change::{counted, short};
use crate::text::one_line;

const FILES_SHOWN: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Files {
    pub count: usize,
    pub names: Vec<String>,
}

impl Files {
    fn only_in(one: &BTreeSet<String>, other: &BTreeSet<String>) -> Files {
        let names: Vec<String> = one.difference(other).cloned().collect();
        Files {
            count: names.len(),
            names,
        }
    }

    fn leaves_out_the_names(&mut self) -> usize {
        std::mem::take(&mut self.names).len()
    }

    fn human(&self) -> String {
        if self.names.is_empty() {
            return counted(self.count, "file");
        }
        let shown: Vec<String> = self
            .names
            .iter()
            .take(FILES_SHOWN)
            .map(|name| one_line(name))
            .collect();
        let more = match self.names.len() - shown.len() {
            0 => String::new(),
            more => format!(" and {more} more, all of them in `pr show --json`"),
        };
        format!("{}{more}", shown.join(", "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MovedOn {
    pub written_for: String,
    pub commits_since: usize,
    pub new_files: Files,
    pub files_no_longer_touched: Files,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OfDescription {
    MovedOn(MovedOn),
    NotCompared(String),
}

impl MovedOn {
    pub fn leaves_out_the_names(&mut self) -> usize {
        self.new_files.leaves_out_the_names() + self.files_no_longer_touched.leaves_out_the_names()
    }

    fn human(&self) -> String {
        let since = match self.commits_since {
            0 => String::new(),
            some => format!(", {} ago", counted(some, "commit")),
        };
        let mut lines = vec![format!(
            "The description was written for commit {}{since}, and the change is another one now:",
            short(&self.written_for)
        )];
        for (says, files) in [
            ("new to it since then", &self.new_files),
            ("no longer touched by it", &self.files_no_longer_touched),
        ] {
            if files.count > 0 {
                lines.push(format!("- {says}: {}", files.human()));
            }
        }
        if lines.len() == 1 {
            lines.push(String::from("- it touches the same files in another way"));
        }
        lines.push(String::from(
            "To describe it as it is now, call open with a title and sections. It leaves a text someone else wrote or changed: where that one is right as it stands, give the same text for its section, or this will be said again.",
        ));
        lines.join("\n")
    }
}

impl OfDescription {
    pub fn human(&self) -> String {
        match self {
            OfDescription::MovedOn(moved_on) => moved_on.human(),
            OfDescription::NotCompared(why) => format!(
                "Whether the description still matches the commits could not be told: {why}"
            ),
        }
    }
}

struct Commits<'r> {
    root: &'r Path,
    git: Git<'static>,
}

impl Commits<'_> {
    fn in_the_clone<'r>(root: &'r Path, wanted: &[&str]) -> anyhow::Result<Commits<'r>> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let mut missing = Vec::new();
        for commit in wanted {
            let named = format!("{commit}^{{commit}}");
            if git.ran(root, &["cat-file", "-e", &named])?.code != Some(0) {
                missing.push(*commit);
            }
        }
        if !missing.is_empty() {
            let remote = remote_of(root)?;
            let from = ["--no-write-fetch-head", &remote];
            let fetched = git.ran(root, &[&FETCH[..], &from, &missing].concat())?;
            let named: Vec<&str> = missing.iter().map(|commit| short(commit)).collect();
            anyhow::ensure!(
                fetched.code == Some(0),
                "this clone lacks {}, and {remote} did not give it: {}",
                named.join(", "),
                fetched.stderr.trim()
            );
        }
        Ok(Commits { root, git })
    }

    fn fork_point(&self, base: &str, head: &str) -> anyhow::Result<String> {
        self.git
            .run(self.root, &["merge-base", base, head])
            .with_context(|| {
                format!(
                    "this clone holds no commit that {} and the base share",
                    short(head)
                )
            })
    }

    fn files(&self, from: &str, to: &str) -> anyhow::Result<BTreeSet<String>> {
        Ok(between(&self.git, self.root, from, to)?
            .into_iter()
            .map(|entry| entry.path)
            .collect())
    }

    fn since(&self, before: &str, base: &str, head: &str) -> anyhow::Result<usize> {
        let both = format!("{before}...{head}");
        let without_the_base = format!("^{base}");
        let count = self.git.run(
            self.root,
            &[
                "rev-list",
                "--count",
                "--cherry-pick",
                "--right-only",
                "--no-merges",
                &both,
                &without_the_base,
            ],
        )?;
        count.parse().context("git rev-list gave no number")
    }

    fn only_took_in_the_base(
        &self,
        before: &str,
        commits_since: usize,
        head: &str,
    ) -> anyhow::Result<bool> {
        if commits_since > 0 {
            return Ok(false);
        }
        let args = ["merge-base", "--is-ancestor", before, head];
        let ran = self.git.ran(self.root, &args)?;
        match ran.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => anyhow::bail!(
                "whether {} is still in the branch could not be told: {}",
                short(before),
                ran.stderr.trim()
            ),
        }
    }

    fn is_the_same_change(
        &self,
        written: &WrittenFor,
        fork_point: &str,
        head: &str,
    ) -> anyhow::Result<bool> {
        let from = format!("--merge-base={}", written.fork_point);
        let put = self.git.ran(
            self.root,
            &[
                "merge-tree",
                "--write-tree",
                "--no-messages",
                &from,
                fork_point,
                &written.commit,
            ],
        )?;
        let tree = self
            .git
            .run(self.root, &["rev-parse", &format!("{head}^{{tree}}")])?;
        Ok(put.code == Some(0) && put.stdout.trim() == tree)
    }
}

pub fn written_for(root: &Path, base_commit: &str, commit: &str) -> anyhow::Result<WrittenFor> {
    let commits = Commits::in_the_clone(root, &[base_commit, commit])?;
    Ok(WrittenFor {
        commit: commit.to_owned(),
        fork_point: commits.fork_point(base_commit, commit)?,
    })
}

fn compared(
    root: &Path,
    written: &WrittenFor,
    base_commit: Option<&str>,
    head: &str,
) -> anyhow::Result<Option<MovedOn>> {
    if written.commit == head {
        return Ok(None);
    }
    let base_commit = base_commit.context("the base branch is gone")?;
    let commits = Commits::in_the_clone(root, &[base_commit, head, &written.commit])?;
    let fork_point = commits.fork_point(base_commit, head)?;
    let before = commits.files(&written.fork_point, &written.commit)?;
    let now = commits.files(&fork_point, head)?;
    let commits_since = commits.since(&written.commit, base_commit, head)?;
    let is_as_described = before == now
        && (commits.only_took_in_the_base(&written.commit, commits_since, head)?
            || commits.is_the_same_change(written, &fork_point, head)?);
    Ok((!is_as_described).then(|| MovedOn {
        written_for: written.commit.clone(),
        commits_since,
        new_files: Files::only_in(&now, &before),
        files_no_longer_touched: Files::only_in(&before, &now),
    }))
}

pub fn since_the_description(
    root: &Path,
    written: &WrittenFor,
    base_commit: Option<&str>,
    head: &str,
) -> Option<OfDescription> {
    match compared(root, written, base_commit, head) {
        Ok(moved_on) => moved_on.map(OfDescription::MovedOn),
        Err(error) => Some(OfDescription::NotCompared(one_line(&format!("{error:#}")))),
    }
}
