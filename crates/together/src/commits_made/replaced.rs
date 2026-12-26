use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use wf::first_look::WorkTree;

use crate::git::{AUTHOR_AND_SUBJECT, BETWEEN_PARTS, CommitsRead, path_from};
use crate::logs::{Act, Line, Rebase};

const BEGINS_A_COMMIT: u8 = 1;
const PARTS_THAT_TELL_WHO_WROTE_IT_WHEN: usize = 3;
const ASKS_ABOUT_AT_MOST: &str = "--max-count=1000";

#[derive(Debug, Clone)]
struct Old {
    id: String,
    author_and_subject: String,
    files: BTreeSet<PathBuf>,
}

struct Folded<'l> {
    begins_after: Option<usize>,
    into: &'l str,
}

fn authored(author_and_subject: &str) -> Vec<&str> {
    author_and_subject
        .split(BETWEEN_PARTS)
        .take(PARTS_THAT_TELL_WHO_WROTE_IT_WHEN)
        .collect()
}

fn no_longer_there(tree: &WorkTree, rebase: &Rebase, tip: &str) -> anyhow::Result<Vec<Old>> {
    let format = format!("--format=%x01%H%x1f{AUTHOR_AND_SUBJECT}");
    let mut asked = vec![
        "log",
        "--ignore-missing",
        "--topo-order",
        "--reverse",
        "--no-show-signature",
        "--diff-merges=first-parent",
        "--name-only",
        "--no-renames",
        "-z",
        ASKS_ABOUT_AT_MOST,
        &format,
    ];
    asked.extend(rebase.was_at.iter().map(String::as_str));
    asked.extend(["--not", tip, "--"]);
    let answer = tree.git(&asked, None, None)?;
    let mut found: Vec<Old> = Vec::new();
    for part in answer.split(|byte| *byte == 0) {
        if let Some(head) = part.strip_prefix(&[BEGINS_A_COMMIT]) {
            let head = String::from_utf8_lossy(head);
            if let Some((id, author_and_subject)) = head.split_once(BETWEEN_PARTS) {
                found.push(Old {
                    id: id.to_owned(),
                    author_and_subject: author_and_subject.to_owned(),
                    files: BTreeSet::new(),
                });
            }
        } else if let Some(old) = found.last_mut() {
            let path = match old.files.is_empty() {
                true => part.strip_prefix(b"\n").unwrap_or(part),
                false => part,
            };
            if !path.is_empty() {
                old.files.insert(path_from(path));
            }
        }
    }
    Ok(found)
}

pub fn replaced_in(
    tree: &WorkTree,
    rebase: &Rebase,
    read: &CommitsRead,
) -> anyhow::Result<HashMap<String, Vec<String>>> {
    let Some(tip) = rebase.lines.last() else {
        return Ok(HashMap::new());
    };
    let old = no_longer_there(tree, rebase, &tip.to)?;
    Ok(matched(&rebase.lines, &old, rebase.has_ended, read))
}

fn matched(
    lines: &[Line],
    old: &[Old],
    has_ended: bool,
    read: &CommitsRead,
) -> HashMap<String, Vec<String>> {
    let written = |id: &str| {
        let of_old = || old.iter().find(|old| old.id == id);
        read.get(id)
            .map(|commit| commit.author_and_subject.as_str())
            .or_else(|| of_old().map(|old| old.author_and_subject.as_str()))
    };
    let mut place: HashMap<&str, usize> = old
        .iter()
        .enumerate()
        .filter(|(_, old)| lines.iter().any(|line| line.from == old.id))
        .map(|(nth, old)| (old.id.as_str(), nth))
        .collect();
    let mut led_somewhere: BTreeSet<usize> = place.values().copied().collect();
    let is_a_fold = |line: &Line| line.act == Act::FoldsIntoTheLast;
    let replayed = || {
        let lines = lines.iter();
        lines.filter(|line| line.act.replays() && !is_a_fold(line))
    };
    for is_the_same in [
        (|one: &str, other: &str| one == other) as fn(&str, &str) -> bool,
        |one, other| authored(one) == authored(other),
    ] {
        for line in replayed() {
            let Some(new) = written(&line.to).filter(|_| !place.contains_key(line.to.as_str()))
            else {
                continue;
            };
            let its_old = old.iter().enumerate().find(|(nth, old)| {
                !led_somewhere.contains(nth) && is_the_same(new, &old.author_and_subject)
            });
            if let Some((nth, _)) = its_old {
                led_somewhere.insert(nth);
                place.insert(&line.to, nth);
            }
        }
    }
    let mut replaced: HashMap<String, Vec<String>> = HashMap::new();
    let mut folded: Vec<Folded<'_>> = Vec::new();
    for line in lines.iter().filter(|line| line.act.replays()) {
        let its_old = place.get(line.to.as_str()).and_then(|nth| old.get(*nth));
        if let Some(its_old) = its_old {
            replaced.insert(line.to.clone(), vec![its_old.id.clone()]);
            continue;
        }
        let same_author = written(&line.from)
            .zip(written(&line.to))
            .is_some_and(|(from, to)| authored(from) == authored(to));
        if !is_a_fold(line) && !same_author {
            continue;
        }
        replaced.insert(line.to.clone(), vec![line.from.clone()]);
        if line.act == Act::Replays {
            continue;
        }
        match folded.last_mut() {
            Some(last) if last.into == line.from => last.into = &line.to,
            _ => folded.push(Folded {
                begins_after: place.get(line.from.as_str()).copied(),
                into: &line.to,
            }),
        }
    }
    if !has_ended {
        return replaced;
    }
    for (nth, old) in old.iter().enumerate() {
        if led_somewhere.contains(&nth) || old.files.is_empty() {
            continue;
        }
        let holds_it = |folded: &&Folded<'_>| {
            read.get(folded.into).is_some_and(|commit| {
                let holds = |path: &PathBuf| commit.files.iter().any(|listed| listed.path == *path);
                old.files.iter().all(holds)
            })
        };
        let into = folded
            .iter()
            .filter(holds_it)
            .max_by_key(|folded| folded.begins_after.filter(|begins| *begins < nth));
        if let Some(into) = into
            && let Some(replaced) = replaced.get_mut(into.into)
        {
            replaced.push(old.id.clone());
        }
    }
    replaced
}
