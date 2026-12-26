use anyhow::{Context, bail};
use clap::Args;
use lane::{BaseMerge, BaseUndone};
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::branch::base_of_the_pull_request;
use crate::brought_in::{BaseTold, undone_in_words};
use crate::merging::Merging;
use crate::rules::asks_for_rebased_branches;
use crate::text::one_line;
use crate::verb::{Said, Verb};

const BRANCH: &str = "The remote's branch to merge in. Without it, the one the open pull request of this branch merges into, else the one this factory lands on";
const UNDO: &str = "Undo the merge, finished or not, with every edit made since it began, and leave the branch at its old commit";

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Base {
    #[arg(value_name = "BRANCH", help = BRANCH, conflicts_with = "undo", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    #[serde(default)]
    branch: Option<String>,
    #[arg(long, help = UNDO)]
    #[serde(default)]
    undo: bool,
}

impl Verb for Base {
    const NAME: &'static str = "base";
    const ABOUT: &'static str = "Merge the remote's newest base into the branch checked out here, settle the conflicts this factory can, and list those left with the base's commits behind them. Call it again after settling those to finish the merge. It pushes nothing";

    fn properties() -> Value {
        json!({
            "branch": {"type": "string", "minLength": 1, "description": BRANCH},
            "undo": {"type": "boolean", "description": UNDO},
        })
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Merging) -> anyhow::Result<Said> {
        if self.undo {
            if self.branch.is_some() {
                bail!("undo takes no branch: it undoes the one merge made here");
            }
            let undone = base_undone(checkout)?;
            return Ok(Said {
                answer: undone_in_words(&undone).into(),
                json: serde_json::to_value(&undone)?,
                exit: 0,
            });
        }
        let told = bring_in_base(checkout, self.branch.as_deref())?;
        Ok(Said {
            answer: told.human().into(),
            json: serde_json::to_value(&told)?,
            exit: 0,
        })
    }
}

fn merge<'a>(checkout: &Checkout<'a>) -> BaseMerge<'a> {
    BaseMerge::in_checkout(checkout.root, &checkout.default_branch.resolvers)
}

pub fn base_undone(checkout: &Checkout<'_>) -> anyhow::Result<BaseUndone> {
    Ok(merge(checkout).undoes()?)
}

pub fn bring_in_base(checkout: &Checkout<'_>, asked: Option<&str>) -> anyhow::Result<BaseTold> {
    let merge = merge(checkout);
    let (gh, root) = (checkout.gh, checkout.root);
    if merge.is_under_way()? {
        return Ok(BaseTold::of(gh, root, merge.finishes(asked)?, Vec::new()));
    }
    let branch = merge.branch_to_bring_it_into()?;
    let lands_on = checkout.default_branch;
    let base = match asked {
        Some(asked) => asked.to_owned(),
        None => base_of_the_pull_request(checkout, &branch)
            .with_context(|| {
                format!("cannot tell which branch {branch} is to merge into, so name it")
            })?
            .unwrap_or_else(|| lands_on.name.clone()),
    };
    if branch == base && lands_on.fork.is_none() {
        bail!(lane::BaseMergeError::OnTheBase(branch));
    }
    let mut notes = Vec::new();
    match asks_for_rebased_branches(gh, root, &base) {
        Ok(false) => {}
        Ok(true) => bail!(
            "this repository asks for rebased branches, since rebasing is the only way it merges into {base}, so nothing was done: git fetch {remote} {base}, then git rebase {remote}/{base}",
            remote = lands_on.remote
        ),
        Err(error) => notes.push(format!(
            "whether this repository asks for rebased branches could not be read: {}",
            one_line(&format!("{error:#}"))
        )),
    }
    let brought = merge.brings_in(&lands_on.remote, &base)?;
    Ok(BaseTold::of(gh, root, brought, notes))
}
