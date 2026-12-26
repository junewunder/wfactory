use clap::Args;
use lane::{HeldBy, StartOn, WorkStart, WorkStarted, issue_of_key};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use wf::Checkout;

use crate::host::host_of;
use crate::issue::link::Asked;
use crate::verb::{Chosen, Said, Verb};
use crate::verbs::{issue_property, title_property};

const ISSUE: &str = "The number of the issue to start";
pub const TITLE: &str =
    "What the work is, when there is no issue for it. It names the branch and the draft";
pub const TREE: &str = "Work in a new work tree beside the main checkout, prepared as the factory prepares a lane's, and leave this checkout as it is";
const SHORT_COMMIT: usize = 9;

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    #[arg(value_name = "ISSUE", help = ISSUE, value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default, deserialize_with = "by_its_number")]
    issue: Option<u64>,
    #[arg(long, value_name = "TITLE", help = TITLE)]
    #[serde(default)]
    title: Option<String>,
    #[arg(long, help = TREE)]
    #[serde(default)]
    tree: bool,
}

fn by_its_number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    match Option::<Asked>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Asked::Number(number)) => Ok(Some(number)),
        Some(Asked::Link(_)) => Err(serde::de::Error::custom(
            "start takes the number of an issue of this repository, not a link",
        )),
    }
}

impl Verb for Start {
    const NAME: &'static str = "start";
    const ABOUT: &'static str = "Start work on an issue, before the first edit: unless someone has it already, make a branch from the base as the remote has it now, push it and open a draft that shows the issue is taken. Asked again, it gives the same branch and draft";

    fn properties() -> Value {
        json!({
            "issue": issue_property(),
            "title": title_property(),
            "tree": {"type": "boolean", "description": TREE},
        })
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Chosen) -> anyhow::Result<Said> {
        let on = match (self.issue, &self.title) {
            (Some(issue), None) => StartOn::Issue(issue),
            (None, Some(title)) => StartOn::Title(title.clone()),
            _ => anyhow::bail!("give either the issue's number or a title (--title by hand)"),
        };
        host_of(checkout)?.starts(on, self.tree)
    }
}

pub fn work_start<'a>(checkout: &Checkout<'a>, on: StartOn, in_a_new_tree: bool) -> WorkStart<'a> {
    WorkStart {
        starting: checkout.starting,
        root: checkout.root,
        state_dir: checkout.state_dir,
        gh: checkout.gh,
        on,
        in_a_new_tree,
    }
}

pub fn told(started: &WorkStarted) -> String {
    let WorkStarted {
        key,
        branch,
        begins_at,
        base,
        work_in,
        started_before,
        held_by,
        replaced,
        would_be_taken_as,
    } = started;
    let work = issue_of_key(key).map_or_else(
        || String::from("this work"),
        |at| format!("{}#{}", at.repo, at.number),
    );
    let at = &begins_at[..begins_at.len().min(SHORT_COMMIT)];
    let mut lines = vec![
        if *started_before {
            format!("You started {work} before: go on with the branch {branch}.")
        } else {
            let has_it = match held_by {
                HeldBy::BranchOfThisClone => "",
                HeldBy::Draft { .. } | HeldBy::BranchAlone | HeldBy::Nothing => {
                    " as the remote has it now"
                }
            };
            format!(
                "Started {work} on the new branch {branch}, from {base}{has_it}. It begins at {at}."
            )
        },
        format!("Work in {}.", work_in.display()),
        match held_by {
            HeldBy::Draft { number, url } => format!(
                "The draft #{number} ({url}) shows that it is taken. Closing it lets the work go."
            ),
            HeldBy::BranchAlone => String::from(
                "This factory opens no draft for it, so the pushed branch alone shows that it is taken. Deleting the branch on the remote lets the work go.",
            ),
            HeldBy::BranchOfThisClone => String::from(
                "This repository has no remote, so the branch is only in this clone, and it alone shows that the work is begun.",
            ),
            HeldBy::Nothing => String::from(
                "The account gh is signed in as may not push here, so the branch is only in this clone. It holds nothing: anyone else can start the same work.",
            ),
        },
    ];
    if let Some(replaced) = replaced {
        lines.push(format!(
            "It took the place of an earlier claim that holds the work no longer: the branch was at {replaced} on the remote."
        ));
    }
    if let Some(kind) = would_be_taken_as {
        let first = match held_by {
            HeldBy::Draft { number, .. } => {
                format!("close the draft with gh pr close {number} --delete-branch, then ")
            }
            HeldBy::BranchAlone => String::from("delete the branch on the remote, then "),
            HeldBy::BranchOfThisClone | HeldBy::Nothing => String::new(),
        };
        lines.push(format!(
            "Better: this factory has a program for this issue ({kind}), which also checks and lands the work. To use it, {first}take {key}."
        ));
    }
    lines.join("\n")
}
