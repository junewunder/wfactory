use std::path::Path;

use rusqlite::params;
use serde::Deserialize;

use crate::gather::{GATHERED_DIR, write_gathered};
use crate::git::{Git, ToolError, failed};
use crate::journal::read_journaled;
use crate::review::{DIFF_IN_PROMPT_MAX, REVIEW_DIFF, REVIEW_STEP, ReviewRecord, Reviewed};
use crate::{Cx, Error};

pub const SINCE_REVIEW_DIFF: &str = "since-review.diff";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EarlierVerdict {
    Passed,
    AskedForAFix { findings: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EarlierReview {
    commit: String,
    verdict: EarlierVerdict,
}

#[derive(Deserialize)]
struct ReviewedCommit {
    commit: String,
}

struct MergedByGit {
    tree: String,
    conflicts: Vec<String>,
}

pub(crate) struct UnderReview<'a> {
    pub root: &'a Path,
    pub work_tree: &'a Path,
    pub commit: &'a str,
    pub diffed_from: &'a str,
    pub whole_diff: &'a str,
}

impl Cx<'_> {
    pub(crate) fn earlier_review(&self, before_seq: u32) -> Result<Option<EarlierReview>, Error> {
        type Row = (i64, String, String, Option<String>);
        let ended: Vec<Row> = self
            .store
            .sql()?
            .prepare(
                "SELECT id, input, result, build FROM effect
                 WHERE unit = ?1 AND attempt = ?2 AND seq < ?3 AND kind = ?4 AND result IS NOT NULL
                 ORDER BY seq DESC",
            )?
            .query_map(
                params![self.unit.id.0, self.attempt, before_seq, REVIEW_STEP],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?
            .collect::<Result<_, _>>()?;
        let this = &self.settings.build;
        for (effect, input, result, began_by) in ended {
            let began_by = began_by.as_deref();
            let record: Option<ReviewRecord> =
                read_journaled(effect, "result", &result, began_by, this)?;
            let verdict = match record.map(|record| record.reviewed) {
                Some(Reviewed::Pass { .. }) => EarlierVerdict::Passed,
                Some(Reviewed::Fix { findings }) => EarlierVerdict::AskedForAFix { findings },
                Some(Reviewed::NoVerdict { .. }) | None => continue,
            };
            let step: Option<ReviewedCommit> =
                read_journaled(effect, "input", &input, began_by, this)?;
            if let Some(ReviewedCommit { commit }) = step {
                return Ok(Some(EarlierReview { commit, verdict }));
            }
        }
        Ok(None)
    }
}

impl EarlierReview {
    pub(crate) fn section(
        &self,
        git: &Git<'_>,
        under_review: &UnderReview<'_>,
        whole_change: impl FnOnce() -> Result<String, Error>,
    ) -> Result<String, Error> {
        let UnderReview {
            root,
            work_tree,
            commit,
            diffed_from,
            whole_diff,
        } = *under_review;
        write_gathered(work_tree, REVIEW_DIFF, whole_diff)?;
        let merged = merged_by_git(git, root, &self.commit, diffed_from)?;
        let since = git.run(root, &["diff", &merged.tree, commit])?;
        let verdict = self.verdict_section();
        let whole_at = format!(
            "The whole change, against {diffed_from}, where it meets the branch it lands on, is at `{GATHERED_DIR}/{REVIEW_DIFF}`."
        );
        let conflicts = conflicts_in_words(&merged.conflicts);
        if since.is_empty() && !conflicts.is_empty() {
            return Ok(format!(
                "{verdict}\n\n## What changed since that review\n\nThe branch this work lands on was merged in.{conflicts}\n\nThe commit under review holds exactly what git left, so no diff shows how these conflicts were resolved: check that what git left is right. {whole_at}{}",
                whole_change()?
            ));
        }
        if since.is_empty() {
            return Ok(format!(
                "{verdict}\n\nNothing changed since that review, except for what the branch this work lands on brought in. {whole_at}{}",
                whole_change()?
            ));
        }
        let conflicts = if conflicts.is_empty() {
            conflicts
        } else {
            conflicts + &resolution_in_words(&self.commit, diffed_from)
        };
        let in_prompt = verdict.len() + conflicts.len() + since.len();
        let shown = if in_prompt <= DIFF_IN_PROMPT_MAX {
            format!("```diff\n{since}\n```")
        } else {
            write_gathered(work_tree, SINCE_REVIEW_DIFF, &since)?;
            let stat = git.run(root, &["diff", "--stat", &merged.tree, commit])?;
            format!(
                "This diff is {} bytes, too long to show here: read it at `{GATHERED_DIR}/{SINCE_REVIEW_DIFF}`. What it changes:\n\n```\n{stat}\n```",
                since.len()
            )
        };
        Ok(format!(
            "{verdict}\n\n## What changed since that review\n\nCommit {commit} is under review now. The work tree you are in holds it. The diff below goes from {} to it and leaves out what the branch this work lands on brought in by itself.{conflicts}\n\n{shown}\n\n{whole_at}\n",
            self.commit
        ))
    }

    fn verdict_section(&self) -> String {
        let commit = &self.commit;
        let said = match &self.verdict {
            EarlierVerdict::Passed => {
                format!("A review of this work at commit {commit} passed it.")
            }
            EarlierVerdict::AskedForAFix { findings } => format!(
                "A review of this work at commit {commit} asked for a fix. Its findings:\n\n{findings}"
            ),
        };
        format!("\n\n## The earlier review\n\n{said}")
    }
}

fn conflicts_in_words(conflicts: &[String]) -> String {
    if conflicts.is_empty() {
        return String::new();
    }
    format!(
        " Merging that branch conflicted:\n\n```\n{}\n```",
        conflicts.join("\n")
    )
}

fn resolution_in_words(ours: &str, theirs: &str) -> String {
    format!(
        "\n\nThe diff starts from the merge as git left it. Where git wrote both sides into a file, it removes the conflict markers and the lines not kept: `<<<<<<< {ours}` marks this work's side and `>>>>>>> {theirs}` the branch's. Where git left one side's version without markers, as for a deleted or a binary file, a resolution that kept that version shows nothing in the diff."
    )
}

fn merged_by_git(
    git: &Git<'_>,
    root: &Path,
    ours: &str,
    theirs: &str,
) -> Result<MergedByGit, ToolError> {
    let args = [
        "merge-tree",
        "--write-tree",
        "--messages",
        "--name-only",
        ours,
        theirs,
    ];
    let ran = git.ran_with(root, &args, &[("LC_ALL", "C")])?;
    let tree = ran.stdout.lines().next().unwrap_or_default();
    if !matches!(ran.code, Some(0 | 1)) || tree.is_empty() {
        return Err(failed(root, &args, &ran));
    }
    let messages = ran
        .stdout
        .split_once("\n\n")
        .map_or("", |(_, messages)| messages);
    Ok(MergedByGit {
        tree: tree.to_owned(),
        conflicts: messages
            .lines()
            .filter(|line| line.starts_with("CONFLICT"))
            .map(str::to_owned)
            .collect(),
    })
}
