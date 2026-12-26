use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use lane::{Leftover, RemoteBranches};
use serde::Serialize;
use store::Store;

use super::Factory;
use crate::commands::{DATABASE_FILE, table};
use crate::hand::Hand;
use crate::output::{Output, Render};

pub(super) const REMOTE_BRANCHES_FUNCTION: &str = "remote-branches";

#[derive(Debug, Serialize)]
pub(super) struct BranchesShown {
    deleting: bool,
    remote: String,
    branches: Vec<BranchShown>,
    others: usize,
    failed: Option<String>,
}

#[derive(Debug, Serialize)]
struct BranchShown {
    branch: String,
    unit: i64,
    title: String,
    commit: String,
    deleted: bool,
    kept_because: Option<String>,
}

impl BranchShown {
    fn of(leftover: Leftover, deleted: bool) -> BranchShown {
        BranchShown {
            branch: leftover.branch,
            unit: leftover.unit.0,
            title: leftover.title,
            commit: leftover.commit,
            deleted,
            kept_because: leftover.kept.map(|kept| kept.to_string()),
        }
    }
}

pub(super) fn delete_leftovers(hand: &mut Hand<'_>) -> Result<(), String> {
    let root = hand.root().map_err(|error| format!("{error:#}"))?;
    let repo = hand.default_branch.of(root);
    let branches = RemoteBranches {
        gh: &hand.gh,
        repo: &repo,
        git_limit: lane::DEFAULT_GIT_LIMIT,
    };
    let leftovers = branches
        .leftovers(hand.store)
        .map_err(|error| error.to_string())?;
    match branches.delete(leftovers.of_done_units).failed {
        None => Ok(()),
        Some(error) => Err(error.to_string()),
    }
}

impl Factory {
    pub(super) fn remote_branches(
        &self,
        yes: bool,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let root = crate::logging::main_checkout().context(
            "remote-branches asks the remote of the factory's checkout, so run it inside that git checkout",
        )?;
        let shown = self.remote_branches_in(&root, yes, state_dir)?;
        out.show(&shown)?;
        Ok(match shown.failed {
            None => ExitCode::SUCCESS,
            Some(_) => ExitCode::FAILURE,
        })
    }

    pub(super) fn remote_branches_in(
        &self,
        root: &Path,
        yes: bool,
        state_dir: &Path,
    ) -> anyhow::Result<BranchesShown> {
        let database = state_dir.join(DATABASE_FILE);
        let store = Store::open_to_read(&database)
            .with_context(|| format!("cannot read the state at {}", database.display()))?;
        let repo = self.default_branch().of(root);
        let branches = RemoteBranches {
            gh: &self.gh,
            repo: &repo,
            git_limit: lane::DEFAULT_GIT_LIMIT,
        };
        let leftovers = branches.leftovers(&store)?;
        let mut shown = BranchesShown {
            deleting: yes,
            remote: repo.pushes_to().to_owned(),
            branches: Vec::new(),
            others: leftovers.others,
            failed: None,
        };
        if yes {
            let ended = branches.delete(leftovers.of_done_units);
            let deleted = ended.deleted.into_iter().map(|one| (one, true));
            let kept = ended.kept.into_iter().map(|one| (one, false));
            shown.branches = deleted
                .chain(kept)
                .map(|(one, deleted)| BranchShown::of(one, deleted))
                .collect();
            shown.failed = ended.failed.map(|error| error.to_string());
        } else {
            shown.branches = leftovers
                .of_done_units
                .into_iter()
                .map(|one| BranchShown::of(one, false))
                .collect();
        }
        Ok(shown)
    }
}

fn branches_in_words(count: usize) -> String {
    match count {
        1 => String::from("1 branch"),
        count => format!("{count} branches"),
    }
}

fn rows(branches: &[&BranchShown]) -> String {
    let rows: Vec<[String; 3]> = branches
        .iter()
        .map(|one| {
            [
                format!("  {}", one.branch),
                format!("unit {}", one.unit),
                one.kept_because
                    .clone()
                    .unwrap_or_else(|| one.title.clone()),
            ]
        })
        .collect();
    table(&rows)
}

impl Render for BranchesShown {
    fn human(&self) -> String {
        let (kept, free): (Vec<_>, Vec<_>) = self
            .branches
            .iter()
            .partition(|one| one.kept_because.is_some());
        let mut lines = vec![match (self.deleting, free.len()) {
            (true, count) => format!("deleted {} from {}", branches_in_words(count), self.remote),
            (false, 0) => format!("no branch of a done unit on {} can go", self.remote),
            (false, count) => format!(
                "{} of done units on {} can go, with --yes",
                branches_in_words(count),
                self.remote
            ),
        }];
        if !free.is_empty() {
            lines.push(rows(&free));
        }
        if !kept.is_empty() {
            lines.push(format!(
                "{} of done units kept:",
                branches_in_words(kept.len())
            ));
            lines.push(rows(&kept));
        }
        if self.others > 0 {
            lines.push(format!(
                "left alone: {} under {} of units that are not done or that this factory does not know",
                branches_in_words(self.others),
                tracker::BRANCH_PREFIX
            ));
        }
        if let Some(failed) = &self.failed {
            lines.push(format!("not finished: {failed}"));
        }
        lines.join("\n")
    }
}
