use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};

use super::{Says, Start, StartLine};
use crate::branch_fetch::Fetches;
use crate::hand::DefaultBranch;

pub const BRANCH: StartLine = StartLine {
    name: "branch",
    rank: 90,
    says: branch,
};
pub const UNCOMMITTED: StartLine = StartLine {
    name: "uncommitted",
    rank: 80,
    says: uncommitted,
};
pub const DISTANCE: StartLine = StartLine {
    name: "distance",
    rank: 70,
    says: distance,
};

const SUBJECT_CHARS: usize = 72;
const NAMES_SHOWN: usize = 3;
const NAME_CHARS: usize = 60;
const STATUS_LETTERS_AND_A_SPACE: usize = 3;
const FETCHED_LATELY: SignedDuration = SignedDuration::from_hours(1);

fn branch(start: &Start) -> anyhow::Result<Says> {
    let on = start.git(&["branch", "--show-current"])?;
    let Some(commit) = start.commit_at("HEAD")? else {
        return Ok(Says::InTheFirstLine(format!(
            "Branch {on}, with no commit yet."
        )));
    };
    let head = start.git(&["log", "-1", "--no-color", "--format=%h%n%ct%n%s", &commit])?;
    let mut fields = head.splitn(3, '\n');
    let (Some(short), Some(at)) = (fields.next(), fields.next()) else {
        anyhow::bail!("cannot read git's answer on the last commit: {head:?}");
    };
    let subject = first_chars(fields.next().unwrap_or_default(), SUBJECT_CHARS);
    let ago = ago(start.now, seconds(at)?);
    let place = match rebase_of(start)? {
        Some(rebased) => format!("Rebase of {rebased} under way, stopped at"),
        None if on.is_empty() => String::from("Detached HEAD, on no branch, at"),
        None => format!("Branch {on} at"),
    };
    Ok(Says::InTheFirstLine(format!(
        "{place} {short} \"{subject}\", committed {ago}."
    )))
}

pub(super) fn rebase_of(start: &Start) -> anyhow::Result<Option<String>> {
    let folders = start.git(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "rebase-merge/head-name",
        "--git-path",
        "rebase-apply/head-name",
    ])?;
    Ok(folders
        .lines()
        .find_map(|file| std::fs::read_to_string(file).ok())
        .map(|name| {
            let name = name.trim();
            name.strip_prefix("refs/heads/").unwrap_or(name).to_owned()
        }))
}

fn uncommitted(start: &Start) -> anyhow::Result<Says> {
    let status = start.git(&["status", "--porcelain", "--untracked-files=all"])?;
    let names: Vec<&str> = status
        .lines()
        .filter_map(|line| line.get(STATUS_LETTERS_AND_A_SPACE..))
        .collect();
    if names.is_empty() {
        return Ok(Says::InTheFirstLine(String::from("Nothing uncommitted.")));
    }
    let files = if names.len() == 1 { "file" } else { "files" };
    Ok(Says::OnItsOwnLine(format!(
        "{} {files} uncommitted: {}.",
        names.len(),
        some_of(&names)
    )))
}

pub(super) fn some_of(names: &[impl AsRef<str>]) -> String {
    let shown: Vec<String> = names
        .iter()
        .take(NAMES_SHOWN)
        .map(|name| last_chars(name.as_ref(), NAME_CHARS))
        .collect();
    let more = match names.len() - shown.len() {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    format!("{}{more}", shown.join(", "))
}

fn distance(start: &Start) -> anyhow::Result<Says> {
    let Start { remote, branch, .. } = start;
    let remotes = start.git(&["remote"])?;
    if !remotes.lines().any(|name| name == remote) {
        return Ok(Says::InTheFirstLine(format!("No remote {remote}.")));
    }
    let tracking = format!("refs/remotes/{remote}/{branch}");
    let Some(tip) = start.commit_at(&tracking)? else {
        return Ok(Says::OnItsOwnLine(format!(
            "{remote}/{branch} was never fetched here: git fetch {remote} gets it."
        )));
    };
    if start.commit_at("HEAD")?.is_none() {
        return Ok(Says::Nothing);
    }
    if start.git(&["rev-parse", "--is-shallow-repository"])? == "true" {
        return Ok(Says::OnItsOwnLine(format!(
            "This clone is shallow, so how far it is from {remote}/{branch} cannot be counted."
        )));
    }
    let counts = start.git(&[
        "rev-list",
        "--left-right",
        "--count",
        &format!("HEAD...{tracking}"),
    ])?;
    let (ahead, behind) = counts
        .split_once('\t')
        .with_context(|| format!("cannot read git's count of commits: {counts:?}"))?;
    let level = (ahead, behind) == ("0", "0");
    let fetched = last_fetched(start, &tracking, &tip)?;
    Ok(match fetched {
        Some(at) if start.now.duration_since(at) <= FETCHED_LATELY => {
            let when = format!("as fetched {}", ago(start.now, at));
            if level {
                Says::InTheFirstLine(format!("Level with {remote}/{branch} {when}."))
            } else {
                Says::OnItsOwnLine(format!(
                    "{ahead} ahead of and {behind} behind {remote}/{branch} {when}."
                ))
            }
        }
        _ => {
            let when = match fetched {
                Some(at) => format!("as last fetched {}", ago(start.now, at)),
                None => String::from("as last fetched, at a time git did not record"),
            };
            let place = if level {
                String::from("No commit apart from")
            } else {
                format!("{ahead} ahead of and {behind} behind")
            };
            Says::OnItsOwnLine(format!(
                "{place} {remote}/{branch} {when}: it may have moved since, which git fetch {remote} would tell."
            ))
        }
    })
}

fn last_fetched(start: &Start, tracking: &str, tip: &str) -> anyhow::Result<Option<Timestamp>> {
    let moved = reflog(start, tracking)?
        .into_iter()
        .map(|(at, _)| at)
        .next();
    let cloned = reflog(start, &format!("refs/remotes/{}/HEAD", start.remote))?
        .into_iter()
        .find(|(_, what)| what.starts_with("clone:"))
        .map(|(at, _)| at);
    let url = start.git(&["remote", "get-url", &start.remote])?;
    let shared =
        PathBuf::from(start.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?);
    let branch = DefaultBranch {
        remote: start.remote.clone(),
        name: start.branch.clone(),
        ..DefaultBranch::default()
    };
    let in_the_background = Fetches::in_repository(&shared, &branch)
        .last()
        .filter(|fetched| fetched.tip == tip)
        .map(|fetched| fetched.at);
    let seen = fetch_heads(&shared)
        .into_iter()
        .filter_map(|file| fetched_the_tip(&file, &start.branch, tip, &url));
    Ok(moved
        .into_iter()
        .chain(cloned)
        .chain(in_the_background)
        .chain(seen)
        .max())
}

pub(super) fn reflog(start: &Start, name: &str) -> anyhow::Result<Vec<(Timestamp, String)>> {
    if start.commit_at(name)?.is_none() {
        return Ok(Vec::new());
    }
    let entries = start.git(&["reflog", "show", "--date=unix", "--format=%gd%x09%gs", name])?;
    entries
        .lines()
        .filter_map(|entry| {
            let (at, what) = entry.split_once('\t')?;
            let at = at.rsplit_once("@{")?.1.strip_suffix('}')?;
            Some(seconds(at).map(|at| (at, what.to_owned())))
        })
        .collect()
}

fn fetch_heads(shared: &Path) -> Vec<PathBuf> {
    let of_linked_trees = std::fs::read_dir(shared.join("worktrees"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|tree| tree.path());
    std::iter::once(shared.to_path_buf())
        .chain(of_linked_trees)
        .map(|folder| folder.join("FETCH_HEAD"))
        .collect()
}

fn fetched_the_tip(file: &Path, branch: &str, tip: &str, url: &str) -> Option<Timestamp> {
    let at = std::fs::metadata(file).ok()?.modified().ok()?;
    let fetched = std::fs::read_to_string(file).ok()?;
    let from = format!("branch '{branch}' of ");
    let url = without_what_fetch_head_leaves_out(url);
    fetched
        .lines()
        .any(|line| {
            let mut fields = line.splitn(3, '\t');
            fields.next() == Some(tip)
                && fields
                    .nth(1)
                    .and_then(|what| what.strip_prefix(&from))
                    .is_some_and(|remote| remote.ends_with(url))
        })
        .then(|| Timestamp::try_from(at).ok())
        .flatten()
}

fn without_what_fetch_head_leaves_out(url: &str) -> &str {
    let url = url.trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    url.split_once('@').map_or(url, |(_, rest)| rest)
}

fn seconds(text: &str) -> anyhow::Result<Timestamp> {
    text.parse()
        .ok()
        .and_then(|seconds| Timestamp::from_second(seconds).ok())
        .with_context(|| format!("cannot read git's time {text:?}"))
}

pub(super) fn ago(now: Timestamp, at: Timestamp) -> String {
    format!("{} ago", lane::age_in_words(now.duration_since(at)))
}

pub(super) fn first_chars(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn last_chars(text: &str, most: usize) -> String {
    match text.char_indices().rev().nth(most) {
        Some((before, left_out)) => format!("…{}", &text[before + left_out.len_utf8()..]),
        None => text.to_owned(),
    }
}
