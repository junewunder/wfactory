use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Bound;

use jiff::Timestamp;
use wf::first_look::WorkTree;

use super::lines::{File, Lines};
use super::worked::Worked;
use crate::rework::Text;
use crate::rework::patches::{self, FORMAT, Patches};

const ASKED_AT_ONCE: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    ByACommit,
    ByNone,
    CannotBeTold,
}

type Added = HashMap<String, Vec<(Timestamp, HashSet<Text>)>>;

struct OnNoBranch {
    at: Timestamp,
    added: HashMap<String, HashSet<Text>>,
}

struct Commits {
    on_a_branch: BTreeSet<String>,
    on_no_branch: BTreeMap<String, OnNoBranch>,
    added_on_branches: Added,
}

fn log(tree: &WorkTree, asked: &[&str], files: &[&str]) -> anyhow::Result<Vec<u8>> {
    let mut args = vec![
        "-c",
        "log.showRoot=true",
        "-c",
        "core.quotePath=false",
        "log",
        "--diff-merges=first-parent",
        "--patch",
        "--unified=0",
        "--inter-hunk-context=0",
        "--no-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--ignore-submodules=all",
        "--no-relative",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-show-signature",
        "--encoding=UTF-8",
        FORMAT,
    ];
    args.extend(asked);
    args.push("--");
    args.extend(files);
    tree.git(&args, None, None)
}

fn texts_added(file: &patches::File<'_>) -> HashSet<Text> {
    let lines = file.hunks.iter().flat_map(|hunk| &hunk.added);
    lines.filter_map(|line| Text::of(line)).collect()
}

fn added_on_branches(
    tree: &WorkTree,
    tip: &str,
    files: &[&str],
    since: Timestamp,
) -> anyhow::Result<Added> {
    let mut added = Added::new();
    let since = format!("--since={}", since.as_second());
    for some in files.chunks(ASKED_AT_ONCE) {
        let log = log(tree, &["--branches", "--remotes", &since, tip], some)?;
        for commit in Patches::of(&log) {
            let commit = commit?;
            for file in commit.files {
                let texts = texts_added(&file);
                added.entry(file.path).or_default().push((commit.at, texts));
            }
        }
    }
    Ok(added)
}

fn still_here_on_no_branch(
    tree: &WorkTree,
    told: &[&str],
) -> anyhow::Result<BTreeMap<String, OnNoBranch>> {
    let mut found = BTreeMap::new();
    for some in told.chunks(ASKED_AT_ONCE) {
        let asked = [&["--no-walk=unsorted", "--ignore-missing"], some].concat();
        let log = log(tree, &asked, &[])?;
        for commit in Patches::of(&log) {
            let commit = commit?;
            let files = commit.files.iter();
            let on_none = OnNoBranch {
                at: commit.at,
                added: files
                    .map(|file| (file.path.clone(), texts_added(file)))
                    .collect(),
            };
            found.insert(commit.commit, on_none);
        }
    }
    Ok(found)
}

fn added_later<'a>(added: &'a Added, file: &str, since: Timestamp) -> Vec<&'a HashSet<Text>> {
    let commits = added.get(file).into_iter().flatten();
    commits
        .filter(|(at, _)| at.as_second() >= since.as_second())
        .map(|(_, texts)| texts)
        .collect()
}

fn most_are_in(wrote: &HashSet<Text>, later: &[&HashSet<Text>]) -> bool {
    let is_in_one = |text: &&Text| later.iter().any(|added| added.contains(text));
    wrote.iter().filter(is_in_one).count() * 2 > wrote.len()
}

fn lines_are_held(added: &Added, worked: &Worked) -> Held {
    let mut files: BTreeMap<&str, (Timestamp, File<()>, bool)> = BTreeMap::new();
    for edit in &worked.edits {
        let (_, file, is_known) = files
            .entry(&edit.file)
            .or_insert_with(|| (edit.at, File::default(), true));
        file.edited((), &edit.lines);
        *is_known &= edit.lines != Lines::Unknown;
    }
    let mut has_known_lines = false;
    let mut may_be_held = false;
    for (name, (first, file, is_known)) in files {
        let later = added_later(added, name, first);
        let wrote: HashSet<Text> = file.texts().collect();
        if wrote.is_empty() || !is_known {
            may_be_held |= !later.is_empty();
            continue;
        }
        has_known_lines = true;
        if most_are_in(&wrote, &later) {
            return Held::ByACommit;
        }
    }
    match may_be_held && !has_known_lines {
        true => Held::CannotBeTold,
        false => Held::ByNone,
    }
}

impl Commits {
    fn hold_a_copy_of_what_it_committed(&self, worked: &Worked) -> Held {
        let mut one_is_gone = false;
        let mut has_known_lines = false;
        for told in commits_told_to(worked) {
            let Some(commit) = beginning_with(&self.on_no_branch, told) else {
                one_is_gone = true;
                continue;
            };
            for (file, wrote) in &commit.added {
                has_known_lines |= !wrote.is_empty();
                let later = added_later(&self.added_on_branches, file, commit.at);
                if most_are_in(wrote, &later) {
                    return Held::ByACommit;
                }
            }
        }
        match has_known_lines && !one_is_gone {
            true => Held::ByNone,
            false => Held::CannotBeTold,
        }
    }

    fn hold(&self, worked: &Worked) -> Held {
        if commits_told_to(worked).any(|told| is_among(&self.on_a_branch, told)) {
            return Held::ByACommit;
        }
        let by_its_edits = lines_are_held(&self.added_on_branches, worked);
        if by_its_edits == Held::ByACommit {
            return Held::ByACommit;
        }
        match self.hold_a_copy_of_what_it_committed(worked) {
            Held::CannotBeTold => by_its_edits,
            by_its_commits => by_its_commits,
        }
    }
}

fn commits_told_to(worked: &Worked) -> impl Iterator<Item = &str> {
    let here = worked.made.iter();
    here.filter(|made| !made.is_of_another_repository)
        .map(|made| made.id.as_str())
}

fn is_among(ids: &BTreeSet<String>, told: &str) -> bool {
    let from_there = ids.range::<str, _>((Bound::Included(told), Bound::Unbounded));
    from_there.take(1).any(|id| id.starts_with(told))
}

fn beginning_with<'a, T>(commits: &'a BTreeMap<String, T>, told: &str) -> Option<&'a T> {
    let mut from_there = commits.range::<str, _>((Bound::Included(told), Bound::Unbounded));
    let (id, commit) = from_there.next()?;
    id.starts_with(told).then_some(commit)
}

fn on_a_branch(tree: &WorkTree, tip: &str) -> anyhow::Result<BTreeSet<String>> {
    let listed = tree.git(
        &["rev-list", "--branches", "--remotes", tip, "--"],
        None,
        None,
    )?;
    Ok(String::from_utf8_lossy(&listed)
        .lines()
        .map(str::to_owned)
        .collect())
}

pub fn held_by_commits<'a>(
    tree: &WorkTree,
    tip: &str,
    sessions: &[&'a Worked],
) -> anyhow::Result<BTreeMap<&'a str, Held>> {
    let edits = || sessions.iter().flat_map(|worked| &worked.edits);
    let Some(first_edit) = edits().map(|edit| edit.at).min() else {
        return Ok(BTreeMap::new());
    };
    let told: BTreeSet<&str> = (sessions.iter())
        .flat_map(|worked| commits_told_to(worked))
        .collect();
    let on_a_branch = match told.is_empty() {
        true => BTreeSet::new(),
        false => on_a_branch(tree, tip)?,
    };
    let on_none: Vec<&str> = told
        .into_iter()
        .filter(|told| !is_among(&on_a_branch, told))
        .collect();
    let on_no_branch = still_here_on_no_branch(tree, &on_none)?;
    let copied = || on_no_branch.values();
    let files: BTreeSet<&str> = edits()
        .map(|edit| edit.file.as_str())
        .chain(copied().flat_map(|commit| commit.added.keys().map(String::as_str)))
        .collect();
    let files: Vec<&str> = files.into_iter().collect();
    let since = copied().map(|commit| commit.at).fold(first_edit, Ord::min);
    let commits = Commits {
        added_on_branches: added_on_branches(tree, tip, &files, since)?,
        on_a_branch,
        on_no_branch,
    };
    Ok(sessions
        .iter()
        .map(|worked| (worked.session.as_str(), commits.hold(worked)))
        .collect())
}
