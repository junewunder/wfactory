use std::collections::HashMap;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use strum::Display;
use wf::first_look::WorkTree;

use crate::git::{log_of_head, path_from};

const MOST_MOVES_ASKED_ABOUT: usize = 100;
const FILES_BETWEEN: [&str; 6] = [
    "diff-tree",
    "--stdin",
    "-r",
    "--name-only",
    "--no-renames",
    "-z",
];
const MERGES_AFTER_A_CONFLICT: &str = "commit (merge)";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Display)]
#[strum(serialize_all = "snake_case")]
pub enum Brings {
    Pull,
    Merge,
    Rebase,
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Commits,
    ToAnotherBranch,
    By(Brings),
}

#[derive(Debug, PartialEq, Eq)]
struct Moved {
    by: Move,
    from: String,
    to: String,
    log_ends: usize,
}

impl Moved {
    fn is_from_nothing(&self) -> bool {
        self.from.bytes().all(|digit| digit == b'0')
    }
}

#[derive(Default)]
pub struct FilesMoved {
    newest_first: Vec<(usize, Move, Vec<PathBuf>)>,
    by_file: HashMap<PathBuf, Vec<usize>>,
}

fn kind_of(why: &str) -> Move {
    let act = why.split_once(": ").map_or(why, |(act, _)| act);
    if act == MERGES_AFTER_A_CONFLICT {
        return Move::By(Brings::Merge);
    }
    match act.split(' ').next().unwrap_or_default() {
        "checkout" | "switch" | "branch" => Move::ToAnotherBranch,
        "pull" => Move::By(Brings::Pull),
        "merge" => Move::By(Brings::Merge),
        "rebase" => Move::By(Brings::Rebase),
        "reset" => Move::By(Brings::Reset),
        _ => Move::Commits,
    }
}

fn moves_in(log: &[u8], after: usize) -> Vec<Moved> {
    let mut moves: Vec<Moved> = Vec::new();
    let mut goes_on = false;
    let mut log_ends = after;
    let added = log.get(after..).unwrap_or_default();
    for line in added.split_inclusive(|byte| *byte == b'\n') {
        log_ends += line.len();
        let line = String::from_utf8_lossy(line);
        let read = line.trim_end().split_once('\t').and_then(|(moved, why)| {
            let mut commits = moved.split(' ');
            Some((commits.next()?, commits.next()?, kind_of(why)))
        });
        let Some((from, to, by)) = read else {
            goes_on = false;
            continue;
        };
        match moves.last_mut() {
            Some(last) if goes_on && last.by == by => {
                to.clone_into(&mut last.to);
                last.log_ends = log_ends;
            }
            _ => moves.push(Moved {
                by,
                from: from.to_owned(),
                to: to.to_owned(),
                log_ends,
            }),
        }
        goes_on = true;
    }
    moves
}

impl FilesMoved {
    pub fn since(tree: &WorkTree, log_bytes: usize) -> anyhow::Result<FilesMoved> {
        let mut found = FilesMoved::default();
        let Some(log) = log_of_head(tree)? else {
            return Ok(found);
        };
        let mut moves = moves_in(&log, log_bytes);
        moves.retain(|moved| moved.from != moved.to && !moved.is_from_nothing());
        moves.reverse();
        moves.truncate(MOST_MOVES_ASKED_ABOUT);
        if moves.is_empty() {
            return Ok(found);
        }
        let pairs: String = moves
            .iter()
            .map(|moved| format!("{} {}\n", moved.to, moved.from))
            .collect();
        let mut input = tempfile::tempfile().context("cannot make a file of commits for git")?;
        input
            .write_all(pairs.as_bytes())
            .and_then(|()| input.rewind())
            .context("cannot write the commits for git")?;
        let answer = tree.git(&FILES_BETWEEN, None, Some(input))?;
        let mut answered = 0;
        for part in answer.split(|byte| *byte == 0) {
            if part.is_empty() {
                continue;
            }
            let next = moves
                .iter()
                .enumerate()
                .skip(answered)
                .find(|(_, moved)| moved.to.as_bytes() == part);
            if let Some((nth, moved)) = next {
                answered = nth + 1;
                found
                    .newest_first
                    .push((moved.log_ends, moved.by, Vec::new()));
            } else if let Some((_, _, files)) = found.newest_first.last_mut() {
                files.push(path_from(part));
            }
        }
        for (nth, (_, _, files)) in found.newest_first.iter_mut().enumerate() {
            for file in files.drain(..) {
                found.by_file.entry(file).or_default().push(nth);
            }
        }
        Ok(found)
    }

    pub fn last_of(&self, file: &Path, after: usize) -> Option<Move> {
        let (log_ends, by, _) = self.newest_first.get(*self.by_file.get(file)?.first()?)?;
        (*log_ends > after).then_some(*by)
    }
}

#[cfg(test)]
mod tests {
    use super::{Brings, Move, moves_in};

    #[test]
    fn moves_of_one_kind_that_follow_each_other_are_one() {
        let log = "a b A <a@b> 1 +0000\tcommit: one\n\
                   b c A <a@b> 2 +0000\trebase (start): checkout main\n\
                   c d A <a@b> 3 +0000\trebase (pick): one\n\
                   d d A <a@b> 4 +0000\trebase (finish): returning to refs/heads/side\n\
                   d e A <a@b> 5 +0000\tpull --rebase origin main (start): checkout e\n\
                   e f A <a@b> 6 +0000\tcommit: pull: one\n\
                   f g A <a@b> 7 +0000\tpull: Fast-forward\n\
                   g h A <a@b> 8 +0000\tcheckout: moving from main to side\n\
                   h i A <a@b> 9 +0000\tcommit (merge): Merge branch 'main'\n\
                   i j A <a@b> 9 +0000\treset: moving to j\n";
        let found = |after| -> Vec<(Move, String)> {
            moves_in(log.as_bytes(), after)
                .into_iter()
                .map(|moved| (moved.by, format!("{}{}", moved.from, moved.to)))
                .collect()
        };
        let all = [
            (Move::Commits, "ab"),
            (Move::By(Brings::Rebase), "bd"),
            (Move::By(Brings::Pull), "de"),
            (Move::Commits, "ef"),
            (Move::By(Brings::Pull), "fg"),
            (Move::ToAnotherBranch, "gh"),
            (Move::By(Brings::Merge), "hi"),
            (Move::By(Brings::Reset), "ij"),
        ]
        .map(|(by, commits)| (by, commits.to_owned()));
        assert_eq!(found(0), all);
        assert_eq!(found(log.find("g h A").unwrap()), all[5..]);
        assert_eq!(found(log.len() + 1), []);
    }
}
