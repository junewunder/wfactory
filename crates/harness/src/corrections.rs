use std::path::Path;

use goals::{Correction, Listing, goal_in_the_same_repo};
use serde::Serialize;
use wf::{Cx, Gathered, Gh, Stop, Workspace};

use crate::intake::Assignment;

pub const GATHERED: &str = "corrections.json";

#[derive(Serialize)]
struct Open {
    goal: u64,
    open_corrections: Vec<Correction>,
}

pub fn gather(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    gh: &Gh,
    repo: &str,
    issue: &Assignment,
) -> Result<Option<Gathered>, Stop> {
    let corrections = cx.gather(workspace, GATHERED, |tree| {
        open_for(&tree.path, gh, repo, issue)
    })?;
    Ok((corrections.bytes() > 0).then_some(corrections))
}

pub fn open_for(
    work_tree: &Path,
    gh: &Gh,
    repo: &str,
    issue: &Assignment,
) -> Result<String, String> {
    let state_dir = lane::state_dir_of(work_tree).ok_or_else(|| {
        format!(
            "{} is not where wf keeps a unit's work tree, so the state directory that holds the goals' corrections is unknown",
            work_tree.display()
        )
    })?;
    let Some(goal) = goal_of(state_dir, issue)? else {
        return Ok(String::new());
    };
    let open = goals::open_corrections(state_dir, gh, work_tree, repo, goal)
        .map_err(|error| format!("{error:#}"))?;
    if open.is_empty() {
        return Ok(String::new());
    }
    serde_json::to_string_pretty(&Open {
        goal,
        open_corrections: open,
    })
    .map_err(|error| error.to_string())
}

fn goal_of(state_dir: &Path, issue: &Assignment) -> Result<Option<u64>, String> {
    let parent_left_out = issue.parent.is_none() && issue.reason.is_some();
    if parent_left_out {
        let listing = Listing::kept(state_dir).map_err(|error| format!("{error:#}"))?;
        return Ok(listing.and_then(|listing| listing.goal_of(&issue.url)));
    }
    let parent = issue.parent.as_ref();
    Ok(goal_in_the_same_repo(
        (issue.number, &issue.url),
        parent.map(|parent| (parent.number, parent.url.as_str())),
    ))
}
