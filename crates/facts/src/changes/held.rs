use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use jiff::Timestamp;
use wf::first_look::WorkTree;

use super::lines::{File, Lines};
use super::worked::Worked;
use crate::rework::Text;
use crate::rework::patches::{FORMAT, Patches};

const FILES_ASKED_AT_ONCE: usize = 1000;

type Added = HashMap<String, Vec<(Timestamp, HashSet<Text>)>>;

fn added_by_commits(tree: &WorkTree, files: &[&str], since: Timestamp) -> anyhow::Result<Added> {
    let mut added = Added::new();
    let since = format!("--since={}", since.as_second());
    for some in files.chunks(FILES_ASKED_AT_ONCE) {
        let mut asked = vec![
            "-c",
            "core.quotePath=false",
            "log",
            "--all",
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

fn holds(added: &Added, worked: &Worked) -> bool {
    let mut files: BTreeMap<&str, (Timestamp, File<()>, bool)> = BTreeMap::new();
    for edit in worked.own_edits() {
        let (_, file, is_known) = files
            .entry(&edit.file)
            .or_insert_with(|| (edit.at, File::default(), true));
        file.edited((), &edit.lines);
        *is_known &= edit.lines != Lines::Unknown;
    }
    files.into_iter().any(|(name, (first, file, is_known))| {
        let commits = added.get(name).into_iter().flatten();
        let mut later = commits
            .filter(|(at, _)| at.as_second() >= first.as_second())
            .map(|(_, texts)| texts)
            .peekable();
        let wrote: HashSet<Text> = file.texts().collect();
        if wrote.is_empty() || !is_known {
            return later.peek().is_some();
        }
        let later: Vec<&HashSet<Text>> = later.collect();
        let held = wrote
            .iter()
            .filter(|text| later.iter().any(|added| added.contains(text)))
            .count();
        held * 2 > wrote.len()
    })
}

pub fn held_by_a_commit<'a>(
    tree: &WorkTree,
    sessions: &[&'a Worked],
) -> anyhow::Result<BTreeSet<&'a str>> {
    let edits = || sessions.iter().flat_map(|worked| worked.own_edits());
    let files: BTreeSet<&str> = edits().map(|edit| edit.file.as_str()).collect();
    let Some(first) = edits().map(|edit| edit.at).min() else {
        return Ok(BTreeSet::new());
    };
    let files: Vec<&str> = files.into_iter().collect();
    let added = added_by_commits(tree, &files, first)?;
    Ok(sessions
        .iter()
        .filter(|worked| holds(&added, worked))
        .map(|worked| worked.session.as_str())
        .collect())
}
