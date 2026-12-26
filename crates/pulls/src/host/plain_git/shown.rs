use std::path::PathBuf;

use lane::hold_trees;
use serde::Serialize;

use crate::body::written_for;
use crate::branch::commit_here;
use crate::change::moved_on::{OfDescription, since_the_description};
use crate::host::plain_git::merged::{MergeTree, merge_tree};
use crate::host::plain_git::trees::{WorkTrees, in_the_way, not_committed};
use crate::host::plain_git::{Branches, PlainGit, holds, short};
use crate::text::one_line;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BranchShown {
    pub branch: String,
    pub commit: String,
    pub base: String,
    pub title: Option<String>,
    pub description: Option<PathBuf>,
    pub since_the_description: Option<OfDescription>,
    pub is_merged: bool,
    pub in_the_way: Vec<String>,
    pub not_committed: Vec<String>,
    pub conflicts: Vec<String>,
    pub checks: Option<String>,
    pub not_known: Vec<String>,
}

impl BranchShown {
    pub fn human(&self) -> String {
        let commit = short(&self.commit);
        let title = self.title.as_ref().map(|title| format!(" \"{title}\""));
        let named = format!("{}{}", self.branch, title.unwrap_or_default());
        let mut lines = vec![match (self.is_merged, self.in_the_way.is_empty()) {
            (true, _) => format!("{named}: {} already holds its commit {commit}.", self.base),
            (false, true) => format!(
                "{named}, at {commit}: nothing found keeps it from merging into {}. merge runs the factory's checks on the merged files first.",
                self.base
            ),
            (false, false) => format!(
                "{named}, at {commit}, cannot be merged into {} yet:",
                self.base
            ),
        }];
        lines.extend(self.in_the_way.iter().map(|what| format!("- {what}")));
        if !self.not_committed.is_empty() {
            lines.push(format!(
                "Note: these files here are not committed, so a merge leaves them out: {}. Commit those that belong to the change, then call open again.",
                self.not_committed.join(", ")
            ));
        }
        lines.extend(
            self.not_known
                .iter()
                .map(|what| format!("Not known: {what}")),
        );
        lines.extend(
            self.since_the_description
                .as_ref()
                .map(OfDescription::human),
        );
        if let Some(description) = &self.description {
            lines.push(format!("Description: {}", description.display()));
        }
        if let Some(checks) = &self.checks {
            lines.push(format!("The checks recorded for this commit:\n{checks}"));
        }
        lines.join("\n")
    }
}

impl PlainGit<'_> {
    pub fn shown(&self) -> anyhow::Result<BranchShown> {
        let root = self.root();
        let Branches {
            branch,
            head,
            base,
            base_tip,
        } = self.branches(None)?;
        let description = self.description_of(&branch);
        let about = description.read()?;
        let is_merged = holds(root, &base_tip, &head)?;
        let mut stands = Vec::new();
        let mut left_out = Vec::new();
        let mut not_known = Vec::new();
        let mut conflicts = Vec::new();
        let mut moved_on = None;
        if !is_merged {
            left_out.extend(not_committed(root)?.iter().map(|path| one_line(path)));
            if let Some(written) = written_for(&description.text()?) {
                moved_on = since_the_description(root, &written, Some(&base_tip), &head);
            }
            match &about {
                None => stands.push(String::from("it has no description yet: call open")),
                Some(about) if about.commit != head => stands.push(format!(
                    "its description is of commit {}: call open again",
                    short(&about.commit)
                )),
                Some(_) => {}
            }
            match merge_tree(root, &base_tip, &head)? {
                MergeTree::Conflicts(files) => {
                    stands.push(format!(
                        "it conflicts with {base} in {}: call base and settle them",
                        files.join(", ")
                    ));
                    conflicts = files;
                }
                MergeTree::Clean(tree) => {
                    let trees = WorkTrees::listed(&hold_trees(self.checkout.state_dir)?, root)?;
                    match trees.holding(&base) {
                        Ok(None) => {}
                        Ok(Some(holder)) => {
                            let files = in_the_way(holder, &base_tip, &tree)?;
                            if !files.is_empty() {
                                stands.push(format!(
                                    "the checkout of {base} at {} has changes of its own in files the merge changes: {}",
                                    holder.display(),
                                    files.join(", ")
                                ));
                            }
                        }
                        Err(why) => stands.push(format!("{why:#}")),
                    }
                }
            }
        }
        let checks = match self.checkout.record.verified() {
            Ok(verified) if verified.tree == commit_here(root)?.tree => {
                Some(verified.for_a_pull_request)
            }
            Ok(_) => {
                not_known.push(String::from(
                    "which checks passed on this commit, since the files here are not those of the commit",
                ));
                None
            }
            Err(why) => {
                not_known.push(format!("which checks passed on this commit: {why}"));
                None
            }
        };
        Ok(BranchShown {
            description: about.as_ref().map(|_| description.file()),
            since_the_description: moved_on,
            title: about.map(|about| about.title),
            branch,
            commit: head,
            base,
            is_merged,
            in_the_way: stands,
            not_committed: left_out,
            conflicts,
            checks,
            not_known,
        })
    }
}
