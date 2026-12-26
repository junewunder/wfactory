use wf::guard::{Asked, WhatRan};
use wf::report::shell::{Ran, RanIn};

use super::deleted::{checks_that_it_is_merged, deletes};
use super::{is_one_of, may_have};
use crate::forced_push::clone::CloneHere;
use crate::shared_stash::printed;

const BEGINS_THE_TIP_OF_A_DELETED_BRANCH: &str = "(was ";

pub fn says_what_it_may_have_deleted(asked: &Asked<'_>) -> Option<WhatRan> {
    let ran = asked.ran_in_folders();
    let deleting: Vec<&RanIn> = ran
        .iter()
        .filter(|found| found.ran.program == "git" && may_have_deleted_commits(&found.ran))
        .collect();
    let printed = printed(&asked.event().moment);
    let deleted_only_branches = deleting
        .iter()
        .all(|found| is_one_of(&found.ran, &["branch"]));
    if deleting.is_empty() || (deleted_only_branches && every_tip_is_held(&deleting, &printed)) {
        return None;
    }
    let removed_a_tree = deleting
        .iter()
        .any(|found| is_one_of(&found.ran, &["worktree"]));
    let (files, tell) = if removed_a_tree {
        (
            " Uncommitted files of a work tree it removed may be gone too.",
            " Tell the person which uncommitted files are gone.",
        )
    } else {
        ("", "")
    };
    Some(WhatRan {
        happened: format!(
            "This git command may have deleted the only copy of some commits, and wf kept none of them.{files}"
        ),
        undo: format!(
            "git fsck --unreachable --no-reflogs names the commits that no ref holds, and git branch NAME COMMIT makes a branch at one of them.{tell}"
        ),
        next_time: String::from(
            "Look with git log NAME --not --remotes first, and push the commits that are to be kept or put a tag on them.",
        ),
    })
}

fn may_have_deleted_commits(ran: &Ran) -> bool {
    let only_shows =
        is_one_of(ran, &["push"]) && may_have(ran, |flags| flags.short('n') || flags.long("--dr"));
    deletes(ran) && !checks_that_it_is_merged(ran) && !only_shows
}

fn every_tip_is_held(deleting: &[&RanIn], printed: &str) -> bool {
    let tips: Vec<&str> = printed
        .split(BEGINS_THE_TIP_OF_A_DELETED_BRANCH)
        .skip(1)
        .filter_map(|after| Some(after.split_once(')')?.0))
        .collect();
    let is_held = |tip: &str| {
        deleting
            .iter()
            .filter_map(|found| found.folder.as_deref())
            .any(|folder| {
                CloneHere::at(folder)
                    .git(&["for-each-ref", "--count=1", "--contains", tip])
                    .text()
                    .is_ok_and(|holder| !holder.is_empty())
            })
    };
    !tips.is_empty() && tips.into_iter().all(is_held)
}
