use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Bound;

use jiff::Timestamp;
use wf::first_look::WorkTree;

use super::lines::{File, Lines};
use super::worked::Worked;
use crate::rework::Text;
use crate::rework::patches::{FORMAT, Patches};

const FILES_ASKED_AT_ONCE: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    ByACommit,
    ByNone,
    CannotBeTold,
}

type Added = HashMap<String, Vec<(Timestamp, HashSet<Text>)>>;

fn added_by_commits(
    tree: &WorkTree,
    tip: &str,
    files: &[&str],
    since: Timestamp,
) -> anyhow::Result<Added> {
    let mut added = Added::new();
    let since = format!("--since={}", since.as_second());
    for some in files.chunks(FILES_ASKED_AT_ONCE) {
        let mut asked = vec![
            "-c",
            "core.quotePath=false",
            "log",
            "--branches",
            "--remotes",
            &since,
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
            tip,
            "--",
        ];
        asked.extend(some);
        let log = tree.git(&asked, None, None)?;
        for commit in Patches::of(&log) {
            let commit = commit?;
            for file in commit.files {
                let lines = file.hunks.iter().flat_map(|hunk| &hunk.added);
                let texts = lines.filter_map(|line| Text::of(line)).collect();
                added.entry(file.path).or_default().push((commit.at, texts));
            }
        }
    }
    Ok(added)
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
        let commits = added.get(name).into_iter().flatten();
        let later: Vec<&HashSet<Text>> = commits
            .filter(|(at, _)| at.as_second() >= first.as_second())
            .map(|(_, texts)| texts)
            .collect();
        let wrote: HashSet<Text> = file.texts().collect();
        if wrote.is_empty() || !is_known {
            may_be_held |= !later.is_empty();
            continue;
        }
        has_known_lines = true;
        let held = wrote
            .iter()
            .filter(|text| later.iter().any(|added| added.contains(text)))
            .count();
        if held * 2 > wrote.len() {
            return Held::ByACommit;
        }
    }
    match may_be_held && !has_known_lines {
        true => Held::CannotBeTold,
        false => Held::ByNone,
    }
}

fn holds(added: &Added, reachable: &BTreeSet<String>, worked: &Worked) -> Held {
    let mut told = commits_told_to(worked).peekable();
    let was_told_of_one = told.peek().is_some();
    if told.any(|told| is_reachable(reachable, told)) {
        return Held::ByACommit;
    }
    match lines_are_held(added, worked) {
        Held::CannotBeTold if was_told_of_one => Held::ByNone,
        held => held,
    }
}

fn commits_told_to(worked: &Worked) -> impl Iterator<Item = &str> {
    let here = worked.made.iter();
    here.filter(|made| !made.is_of_another_repository)
        .map(|made| made.id.as_str())
}

fn is_reachable(reachable: &BTreeSet<String>, told: &str) -> bool {
    let from_there = reachable.range::<str, _>((Bound::Included(told), Bound::Unbounded));
    from_there.take(1).any(|id| id.starts_with(told))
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
    let files: BTreeSet<&str> = edits().map(|edit| edit.file.as_str()).collect();
    let Some(first) = edits().map(|edit| edit.at).min() else {
        return Ok(BTreeMap::new());
    };
    let files: Vec<&str> = files.into_iter().collect();
    let added = added_by_commits(tree, tip, &files, first)?;
    let some_were_told = (sessions.iter()).any(|worked| commits_told_to(worked).next().is_some());
    let reachable = match some_were_told {
        true => on_a_branch(tree, tip)?,
        false => BTreeSet::new(),
    };
    Ok(sessions
        .iter()
        .map(|worked| (worked.session.as_str(), holds(&added, &reachable, worked)))
        .collect())
}
