use std::collections::BTreeMap;
use std::path::Path;

use super::{Branch, Copy};
use crate::git::Git;

const BRANCHES: &str = "refs/heads/";
const SAYS_IN_THE_REFLOG: &str = "kept restore";
const MUST_NOT_EXIST_YET: &str = "";

pub fn restore_branches(top: &Path, copy: &Copy) -> anyhow::Result<Vec<Branch>> {
    copy.before
        .branches
        .iter()
        .map(|kept| {
            let there = branches(top)?;
            let name = name_for(kept, &there);
            if !there.contains_key(&name) {
                let full = format!("{BRANCHES}{name}");
                let makes_it = [
                    "update-ref",
                    "-m",
                    SAYS_IN_THE_REFLOG,
                    &full,
                    &kept.commit,
                    MUST_NOT_EXIST_YET,
                ];
                Git::new(top, &makes_it).bytes()?;
                tracing::info!(
                    name: "kept.branch_restored",
                    copy = copy.id,
                    branch = name,
                    commit = kept.commit,
                    "kept.branch_restored"
                );
            }
            Ok(Branch {
                name,
                commit: kept.commit.clone(),
            })
        })
        .collect()
}

fn branches(top: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    let format = "--format=%(objectname) %(refname)";
    let listed = Git::new(top, &["for-each-ref", format, BRANCHES]).text()?;
    Ok(listed
        .lines()
        .filter_map(|line| {
            let (commit, full) = line.split_once(' ')?;
            Some((full.strip_prefix(BRANCHES)?.to_owned(), commit.to_owned()))
        })
        .collect())
}

fn is_a_folder_of(folder: &str, name: &str) -> bool {
    name.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn name_for(kept: &Branch, there: &BTreeMap<String, String>) -> String {
    let is_below_a_branch = there.keys().any(|had| is_a_folder_of(had, &kept.name));
    let plain = if is_below_a_branch {
        kept.name.replace('/', "-")
    } else {
        kept.name.clone()
    };
    let mut name = plain.clone();
    let mut number = 1;
    loop {
        let is_taken = match there.get(&name) {
            Some(commit) => *commit != kept.commit,
            None => there.keys().any(|had| is_a_folder_of(&name, had)),
        };
        if !is_taken {
            return name;
        }
        number += 1;
        name = format!("{plain}-{number}");
    }
}
