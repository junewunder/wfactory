use std::path::Path;

use anyhow::{Context, bail, ensure};
use lane::{ToolError, hold_trees};
use serde::Serialize;
use wf::{Checkout, TreeToCheck, TreeVerdict};

use crate::body::outside_the_checked_part;
use crate::headings::without_comments;
use crate::host::plain_git::described::{About, Description};
use crate::host::plain_git::scratch::Scratch;
use crate::host::plain_git::trees::{WorkTrees, in_the_way, not_committed};
use crate::host::plain_git::{Branches, GIT, HEADS, PlainGit, holds, short, tip_of};
use crate::merging::Merging;
use crate::text::one_line;

const MOST_MERGES_MADE: usize = 5;
const CONFLICTS: i32 = 1;
const WITHOUT_LOSING_CHANGES: [&str; 5] = [
    "merge",
    "-q",
    "--ff-only",
    "--no-autostash",
    "--no-overwrite-ignore",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "merge", rename_all = "snake_case")]
pub enum MergedHere {
    Merged {
        branch: String,
        base: String,
        commit: String,
        already: bool,
        checks: Vec<String>,
        notes: Vec<String>,
    },
    Checking {
        branch: String,
        base: String,
        what: String,
    },
}

impl MergedHere {
    pub fn human(&self) -> String {
        match self {
            MergedHere::Merged {
                branch,
                base,
                commit,
                already,
                checks,
                notes,
            } => {
                let already = if *already { " already" } else { "" };
                let mut said = vec![format!(
                    "{branch} is merged{already}: {commit} is on {base}."
                )];
                if !checks.is_empty() {
                    said.push(format!(
                        "These checks passed on the merged files: {}.",
                        checks.join(", ")
                    ));
                }
                said.extend(notes.iter().map(|note| format!("Note: {note}.")));
                said.join("\n")
            }
            MergedHere::Checking { branch, base, what } => format!(
                "{branch} is not merged into {base} yet: {what}. Call merge again, which goes on from there."
            ),
        }
    }
}

pub enum MergeTree {
    Clean(String),
    Conflicts(Vec<String>),
}

pub fn merge_tree(root: &Path, base_tip: &str, head: &str) -> Result<MergeTree, ToolError> {
    let args = [
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        "-z",
        base_tip,
        head,
    ];
    let ran = GIT.ran(root, &args)?;
    let mut said = ran.stdout.split('\0').filter(|name| !name.is_empty());
    match (ran.code, said.next()) {
        (Some(0), Some(tree)) => Ok(MergeTree::Clean(tree.to_owned())),
        (Some(CONFLICTS), Some(_)) => Ok(MergeTree::Conflicts(said.map(one_line).collect())),
        _ => Err(GIT.failed(root, &args, &ran)),
    }
}

enum Landed {
    OnTheBase,
    BaseMoved,
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

pub fn merge_here(checkout: &Checkout<'_>, merging: Merging) -> anyhow::Result<MergedHere> {
    PlainGit { checkout }.merged(merging)
}

impl PlainGit<'_> {
    pub fn merged(&self, merging: Merging) -> anyhow::Result<MergedHere> {
        let mut at = self.branches(None)?;
        let description = self.description_of(&at.branch);
        let Some(about) = description.read()? else {
            bail!(
                "{} is not merged: it has no description yet, which the merge commit takes its text from: call open first",
                at.branch
            );
        };
        let scratch = Scratch::held(self.checkout, &description)?;
        for made in 0..MOST_MERGES_MADE {
            if made > 0 {
                at = self.branches(Some(&about.base))?;
            }
            if holds(self.root(), &at.base_tip, &at.head)? {
                return self.is_merged_already(at, scratch);
            }
            ensure!(
                at.head == about.commit,
                "{} is not merged: its description is of commit {}, and the branch is at {} now: call open again, then merge",
                at.branch,
                short(&about.commit),
                short(&at.head)
            );
            self.nothing_is_in_the_way(&at)?;
            let commit = self.merge_commit(&at, &about, &description, &scratch)?;
            let checked = self
                .checkout
                .record
                .check(&TreeToCheck {
                    tree: &scratch.tree,
                    base: &at.base,
                    commit: &commit,
                    puts_the_commit_there: &|| scratch.takes(&commit),
                })
                .map_err(anyhow::Error::msg)?;
            let checks = match checked.verdict {
                TreeVerdict::Passed { checks } => {
                    scratch.holds_the_merge_alone("a check")?;
                    checks
                }
                TreeVerdict::StillRunning { what } => {
                    return Ok(MergedHere::Checking {
                        branch: at.branch,
                        base: at.base,
                        what,
                    });
                }
                TreeVerdict::NotPassed { why } => bail!(
                    "{} is not merged, and {} is as it was: the factory's checks do not pass on the merged files, which are in {}.\n{why}",
                    at.branch,
                    at.base,
                    scratch.tree.display()
                ),
            };
            let now = self.branches(Some(&about.base))?;
            if (&now.base_tip, &now.head) != (&at.base_tip, &at.head) {
                continue;
            }
            if merging == Merging::ByThePerson {
                return Err(self.left_to_the_person(&at, &commit)?);
            }
            match self.lands(&at, &commit)? {
                Landed::BaseMoved => {}
                Landed::OnTheBase => {
                    let mut notes = checked.notes;
                    let left_out = not_committed(self.root())?;
                    if !left_out.is_empty() {
                        let files: Vec<String> =
                            left_out.iter().map(|path| one_line(path)).collect();
                        notes.push(format!(
                            "these files here were not committed, so they are not in it: {}",
                            files.join(", ")
                        ));
                    }
                    return Ok(self.told(at, commit, false, checks, notes, scratch));
                }
            }
        }
        bail!(
            "{} is not merged: {} moved during the checks {MOST_MERGES_MADE} times in a row, and each time the merge had to be made and checked again. Call merge again when it is quieter",
            at.branch,
            about.base
        )
    }

    fn told(
        &self,
        at: Branches,
        commit: String,
        already: bool,
        checks: Vec<String>,
        mut notes: Vec<String>,
        scratch: Scratch<'_>,
    ) -> MergedHere {
        if let Err(error) = scratch.leaves() {
            notes.push(format!(
                "the work tree the merge was checked in could not be removed: {}",
                one_line(&format!("{error:#}"))
            ));
        }
        tracing::info!(
            name: "branch.merged",
            branch = at.branch,
            base = at.base,
            commit,
            already,
            "branch.merged"
        );
        MergedHere::Merged {
            branch: at.branch,
            base: at.base,
            commit,
            already,
            checks,
            notes,
        }
    }

    fn is_merged_already(&self, at: Branches, scratch: Scratch<'_>) -> anyhow::Result<MergedHere> {
        let without_it = format!("^{}", at.head);
        let args = [
            "rev-list",
            "--first-parent",
            "--merges",
            "--parents",
            &at.base_tip,
            &without_it,
        ];
        let merges = GIT.run(self.root(), &args)?;
        let by = merges.lines().find_map(|line| {
            let mut commits = line.split(' ');
            let merge = commits.next()?;
            commits.any(|parent| parent == at.head).then_some(merge)
        });
        let commit = by.unwrap_or(&at.head).to_owned();
        Ok(self.told(at, commit, true, Vec::new(), Vec::new(), scratch))
    }

    fn trees(&self) -> anyhow::Result<WorkTrees> {
        let held = hold_trees(self.checkout.state_dir)?;
        Ok(WorkTrees::listed(&held, self.root())?)
    }

    fn nothing_is_in_the_way(&self, at: &Branches) -> anyhow::Result<()> {
        let Branches {
            branch,
            head,
            base,
            base_tip,
        } = at;
        let tree = match merge_tree(self.root(), base_tip, head)? {
            MergeTree::Clean(tree) => tree,
            MergeTree::Conflicts(files) => bail!(
                "{branch} is not merged, since it conflicts with {base} in {}: call base to bring {base} into the branch, settle them, then call open and merge",
                files.join(", ")
            ),
        };
        let trees = self.trees()?;
        if let Some(holder) = trees.holding(base)? {
            let files = in_the_way(holder, base_tip, &tree)?;
            ensure!(files.is_empty(), in_the_way_in_words(at, holder, &files));
        }
        Ok(())
    }

    fn merge_commit(
        &self,
        at: &Branches,
        about: &About,
        description: &Description,
        scratch: &Scratch<'_>,
    ) -> anyhow::Result<String> {
        let MergeTree::Clean(tree) = merge_tree(self.root(), &at.base_tip, &at.head)? else {
            bail!("{} conflicts with {}", at.branch, at.base);
        };
        let text = outside_the_checked_part(&description.text()?);
        let text = without_comments(&text);
        let message = format!(
            "Merge {} into {}: {}\n\n{}",
            at.branch,
            at.base,
            about.title,
            text.trim()
        );
        let message = message.trim_end();
        let commits = &self.checkout.default_branch.commits;
        let git = GIT.with_commits(commits);
        let signing = git.signing_settings_digest(self.root())?;
        if let Some(made) = scratch.holds(&at.base_tip, &at.head)?
            && git.matches_commit(self.root(), &made, &tree, message)?
            && description.signing_matches(&made, signing.as_deref())?
        {
            return Ok(made);
        }
        if matches!(commits, lane::Commits::Operator { .. }) {
            let made =
                git.commit_tree(self.root(), &tree, &[&at.base_tip, &at.head], message, None)?;
            if let Some(settings) = signing {
                description.keep_signed(&made, &settings)?;
            }
            return Ok(made);
        }
        let args = [
            "commit-tree",
            &tree,
            "-p",
            &at.base_tip,
            "-p",
            &at.head,
            "-F",
            "-",
        ];
        let made = GIT.bytes(self.root(), &args, Some(message.as_bytes()))?;
        Ok(String::from_utf8(made)
            .context("git named the merge commit in no words")?
            .trim()
            .to_owned())
    }

    fn lands(&self, at: &Branches, commit: &str) -> anyhow::Result<Landed> {
        let Branches {
            branch,
            base,
            base_tip,
            ..
        } = at;
        let trees = self.trees()?;
        let ran = match trees.holding(base)? {
            Some(holder) => {
                let refuses_what_is_in_the_way = || {
                    let files = in_the_way(holder, base_tip, commit)?;
                    ensure!(
                        files.is_empty() || tip_of(self.root(), base)? != *base_tip,
                        in_the_way_in_words(at, holder, &files)
                    );
                    anyhow::Ok(())
                };
                refuses_what_is_in_the_way()?;
                let ran = GIT.ran(holder, &[&WITHOUT_LOSING_CHANGES[..], &[commit]].concat())?;
                if ran.code != Some(0) {
                    refuses_what_is_in_the_way()?;
                }
                ran
            }
            None => {
                let named = format!("{HEADS}{base}");
                let reason = format!("merge {branch}");
                let args = ["update-ref", "-m", &reason, &named, commit, base_tip];
                GIT.ran(self.root(), &args)?
            }
        };
        let tip = tip_of(self.root(), base)?;
        if holds(self.root(), &tip, commit)? {
            return Ok(Landed::OnTheBase);
        }
        ensure!(
            tip != *base_tip,
            "{branch} is not merged, and {base} is as it was: git would not move it: {}",
            ran.stderr.trim()
        );
        Ok(Landed::BaseMoved)
    }

    fn left_to_the_person(&self, at: &Branches, commit: &str) -> anyhow::Result<anyhow::Error> {
        let trees = self.trees()?;
        let command = match trees.holding(&at.base)? {
            Some(holder) => format!(
                "git -C {} {} {commit}",
                quoted(holder),
                WITHOUT_LOSING_CHANGES.join(" ")
            ),
            None => format!(
                "git -C {} update-ref {HEADS}{} {commit} {}",
                quoted(self.root()),
                at.base,
                at.base_tip
            ),
        };
        Ok(anyhow::anyhow!(
            "{} is not merged: in this factory the person merges. The factory's checks passed on the merged files. Give them this command, which moves {} to exactly those files, and only while it stands where it does now:\n{command}",
            at.branch,
            at.base
        ))
    }
}

fn in_the_way_in_words(at: &Branches, holder: &Path, files: &[String]) -> String {
    format!(
        "{} is not merged, and {} is as it was: its checkout at {} has changes of its own in files the merge changes, and they are kept: {}. Commit them or move them away there, then call merge again",
        at.branch,
        at.base,
        holder.display(),
        files.join(", ")
    )
}
