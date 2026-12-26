use std::collections::BTreeSet;
use std::path::Path;

use super::Told;
use super::goes_to::GoesTo;
use crate::forced_push::clone::{CloneHere, REMOTE_BRANCHES, USUAL_DEFAULTS};
use crate::git::Git;
use crate::sent_out::{Moment, Place};

const MOVED_BY_A_PUSH: &str = "update by push";

pub fn but_for_what_is_public(told: Vec<Told>, to: &GoesTo, moment: Moment) -> Vec<Told> {
    if told.is_empty() {
        return told;
    }
    let defaults = defaults_then(to, moment).unwrap_or_default();
    let lines: BTreeSet<&str> = told
        .iter()
        .filter(|told| matches!(told.place, Place::File { .. }) && told.path_up_to_it.is_none())
        .map(|told| told.whole_line.trim())
        .collect();
    let mut standing = BTreeSet::new();
    for default in &defaults {
        standing.extend(lines_standing(&to.folder, default, &lines).unwrap_or_default());
    }
    told.iter()
        .filter(|told| match (&told.place, &told.path_up_to_it) {
            (Place::File { .. }, Some(path)) => !defaults
                .iter()
                .any(|default| holds_the_path(&to.folder, default, path)),
            (Place::File { .. }, None) => !standing.contains(told.whole_line.trim()),
            (Place::BranchName, _) => {
                !stood_on_a_remote(to, &told.whole_line, moment).unwrap_or(false)
            }
            _ => true,
        })
        .cloned()
        .collect()
}

fn remotes(to: &GoesTo) -> anyhow::Result<Vec<String>> {
    let clone = CloneHere { folder: &to.folder };
    match &to.remote {
        Some(remote) => clone.remotes_at(remote),
        None => clone.lines(&["remote"]),
    }
}

fn defaults_then(to: &GoesTo, moment: Moment) -> anyhow::Result<Vec<String>> {
    let clone = CloneHere { folder: &to.folder };
    if !clone.has_a_remote()? {
        let before = match moment {
            Moment::AfterItCommitted => "HEAD~1",
            Moment::BeforeItRuns | Moment::AfterItSent => "HEAD",
        };
        return Ok(clone.commit(before)?.into_iter().collect());
    }
    let told = clone.default_of_each_remote()?;
    let mut defaults = Vec::new();
    for remote in remotes(to)? {
        let own = told.iter().find(|default| default.remote == remote);
        let branches = match own {
            Some(own) => vec![own.branch.clone()],
            None => USUAL_DEFAULTS.map(str::to_owned).to_vec(),
        };
        for branch in branches {
            let tracked = format!("{REMOTE_BRANCHES}{remote}/{branch}");
            if let Some(commit) = stood_at(&clone, &tracked, moment)? {
                defaults.push(commit);
                break;
            }
        }
    }
    Ok(defaults)
}

fn stood_at(
    clone: &CloneHere<'_>,
    tracked: &str,
    moment: Moment,
) -> anyhow::Result<Option<String>> {
    let Some(now) = clone.commit(tracked)? else {
        return Ok(None);
    };
    if moment != Moment::AfterItSent {
        return Ok(Some(now));
    }
    let args = [
        "log",
        "--walk-reflogs",
        "--max-count=2",
        "--no-show-signature",
        "--format=%H %gs",
        tracked,
        "--",
    ];
    let moves = clone.lines(&args)?;
    let mut moves = moves.iter().filter_map(|line| line.split_once(' '));
    let is_moved_by_a_push = moves
        .next()
        .is_some_and(|(_, why)| why.starts_with(MOVED_BY_A_PUSH));
    if is_moved_by_a_push {
        Ok(moves.next().map(|(before, _)| before.to_owned()))
    } else {
        Ok(Some(now))
    }
}

fn stood_on_a_remote(to: &GoesTo, branch: &str, moment: Moment) -> anyhow::Result<bool> {
    let clone = CloneHere { folder: &to.folder };
    for remote in remotes(to)? {
        let tracked = format!("{REMOTE_BRANCHES}{remote}/{branch}");
        if stood_at(&clone, &tracked, moment)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn lines_standing(
    folder: &Path,
    default: &str,
    lines: &BTreeSet<&str>,
) -> anyhow::Result<BTreeSet<String>> {
    if lines.is_empty() {
        return Ok(BTreeSet::new());
    }
    let args = [
        "grep",
        "-h",
        "--text",
        "--no-color",
        "--no-line-number",
        "--no-column",
        "--fixed-strings",
        "-f",
        "-",
        default,
    ];
    let patterns: Vec<&str> = lines.iter().copied().collect();
    let found = Git::new(folder, &args)
        .told((patterns.join("\n") + "\n").as_bytes())?
        .bytes_or_none_at_exit_1()?
        .unwrap_or_default();
    Ok(String::from_utf8_lossy(&found)
        .lines()
        .map(str::trim)
        .filter(|line| lines.contains(line))
        .map(str::to_owned)
        .collect())
}

fn holds_the_path(folder: &Path, default: &str, path: &Path) -> bool {
    let args = ["ls-tree", "--full-tree", "--name-only", default];
    Git::new(folder, &args)
        .path(path)
        .bytes()
        .is_ok_and(|named| !named.is_empty())
}
