use std::path::Path;

use rusqlite::params;
use serde::Deserialize;

use crate::findings::as_one_list;
use crate::gather::{GATHERED_DIR, write_gathered};
use crate::git::{Git, ToolError, failed};
use crate::journal::read_journaled;
use crate::review::{DIFF_IN_PROMPT_MAX, REVIEW_DIFF, REVIEW_STEP, ReviewRecord, Reviewed};
use crate::{Cx, Error};

pub const SINCE_REVIEW_DIFF: &str = "since-review.diff";

const WHAT_HOLDS_IT_BACK: &str = "\n\n## What holds the change back now\n\nAn earlier review has read this work, so from now on a finding holds it back only if it is `new` or `asked_for`, or if an earlier review asked for it and it is still open. The test is: is the branch worse with this change than without it? Name what else you find as `further`: it is filed as an issue of its own, and the change goes on without it.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EarlierVerdict {
    Passed,
    AskedForAFix { findings: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EarlierReview {
    commit: String,
    verdict: EarlierVerdict,
    set_aside: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixRound {
    pub attempt: u32,
    pub commit: String,
    pub findings: String,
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

pub(crate) struct EndedReview {
    pub(crate) attempt: u32,
    commit: String,
    pub(crate) record: ReviewRecord,
}

impl Cx<'_> {
    pub(crate) fn ended_reviews(
        &self,
        first_attempt: u32,
        before_seq: u32,
    ) -> Result<Vec<EndedReview>, Error> {
        type Row = (i64, u32, String, String, Option<String>);
        let ended: Vec<Row> = self
            .store
            .sql()?
            .prepare(
                "SELECT id, attempt, input, result, build FROM effect
                 WHERE unit = ?1 AND kind = ?2 AND result IS NOT NULL
                   AND attempt BETWEEN ?3 AND ?4 AND (attempt < ?4 OR seq < ?5)
                 ORDER BY attempt, seq",
            )?
            .query_map(
                params![
                    self.unit.id.0,
                    REVIEW_STEP,
                    first_attempt,
                    self.attempt,
                    before_seq
                ],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )?
            .collect::<Result<_, _>>()?;
        let this = &self.settings.build;
        let mut reviews = Vec::new();
        for (effect, attempt, input, result, began_by) in ended {
            let began_by = began_by.as_deref();
            let record: Option<ReviewRecord> =
                read_journaled(effect, "result", &result, began_by, this)?;
            let step: Option<ReviewedCommit> =
                read_journaled(effect, "input", &input, began_by, this)?;
            if let (Some(record), Some(ReviewedCommit { commit })) = (record, step) {
                reviews.push(EndedReview {
                    attempt,
                    commit,
                    record,
                });
            }
        }
        Ok(reviews)
    }

    pub(crate) fn earlier_review(&self, before_seq: u32) -> Result<Option<EarlierReview>, Error> {
        let ended = self.ended_reviews(self.attempt, before_seq)?;
        let set_aside: Vec<String> = ended
            .iter()
            .flat_map(|review| review.record.set_aside.iter().cloned())
            .collect();
        Ok(ended.into_iter().rev().find_map(|review| {
            let verdict = match review.record.reviewed {
                Reviewed::Pass { .. } => EarlierVerdict::Passed,
                Reviewed::Fix { findings } => EarlierVerdict::AskedForAFix { findings },
                Reviewed::NoVerdict { .. } => return None,
            };
            Some(EarlierReview {
                commit: review.commit,
                verdict,
                set_aside: set_aside.clone(),
            })
        }))
    }

    pub(crate) fn fix_rounds(&self) -> Result<Vec<FixRound>, Error> {
        let mut rounds: Vec<FixRound> = Vec::new();
        for review in self.ended_reviews(1, self.next_seq)? {
            let Reviewed::Fix { findings } = review.record.reviewed else {
                continue;
            };
            let round = FixRound {
                attempt: review.attempt,
                commit: review.commit,
                findings,
            };
            match rounds.last_mut() {
                Some(first_answer)
                    if review.record.what_else.is_some()
                        && first_answer.attempt == round.attempt
                        && first_answer.commit == round.commit =>
                {
                    *first_answer = round;
                }
                _ => rounds.push(round),
            }
        }
        Ok(rounds)
    }
}

impl EarlierReview {
    pub(crate) fn section(
        &self,
        git: &Git<'_>,
        further_is_set_aside: bool,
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
        let verdict = match further_is_set_aside {
            true => self.verdict_section() + &self.what_holds_it_back(),
            false => self.verdict_section(),
        };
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

    fn what_holds_it_back(&self) -> String {
        if self.set_aside.is_empty() {
            return String::from(WHAT_HOLDS_IT_BACK);
        }
        format!(
            "{WHAT_HOLDS_IT_BACK} These were set aside that way already, so do not name them again:\n\n{}",
            as_one_list(self.set_aside.iter().map(String::as_str))
        )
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
