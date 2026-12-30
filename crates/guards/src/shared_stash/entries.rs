use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::git::{Git, fields, is_an_unclear_list, path_of, shared_folder_of, trees_of};

const STASH: &str = "refs/stash";
const BEGINS_THE_MESSAGE: [&str; 2] = ["WIP on ", "On "];
const ON_NO_BRANCH: &str = "(no branch)";
const CLEARS_THE_TREE_AFTER_A_STASH: &str = "reset: moving to HEAD";
const LEAVES_A_BRANCH: &str = "checkout: moving from ";
const LONGEST_CLEARING_SECONDS: i64 = 10;
const FILE_CLOCK_MAY_LAG_SECONDS: i64 = 1;
const HOLDS_THE_UNTRACKED: &str = "^3";
const BETWEEN_PARTS: char = '\u{1f}';

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum On {
    Branch(String),
    NoBranch,
    NotSaid,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: String,
    pub says: String,
    pub at: i64,
    pub on: On,
    pub made_in: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Taken {
    pub says: String,
    pub made_in: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct Move {
    to: String,
    parent: String,
    at: i64,
    says: String,
}

struct Tree {
    path: PathBuf,
    branch: Option<String>,
    moves: Vec<Move>,
}

pub fn repository_of(tree: &Path) -> anyhow::Result<PathBuf> {
    shared_folder_of(tree)
}

pub fn entries(here: &Path) -> anyhow::Result<Vec<Entry>> {
    let any = Git::new(here, &["rev-parse", "--verify", "--quiet", STASH]);
    if any.bytes_or_none_at_exit_1()?.is_none() {
        return Ok(Vec::new());
    }
    let trees = trees(here)?;
    moves_of(here, STASH)?
        .into_iter()
        .map(|entry| {
            let on = said_in(&entry.says);
            let maker = maker(here, &entry, &on, &trees)?;
            Ok(Entry {
                made_in: maker.map(|tree| tree.path.clone()),
                at: entry.at,
                on: maker
                    .and_then(|tree| tree.was_on(&on, entry.at))
                    .unwrap_or(on),
                id: entry.to,
                says: entry.says,
            })
        })
        .collect()
}

pub fn taken(here: &Path, id: &str) -> anyhow::Result<Option<Taken>> {
    let asked = [
        "show",
        "--no-show-signature",
        "--no-patch",
        "--date=raw",
        "--format=%H%x1f%P%x1fcommitted@{%cd}%x1f%s",
        id,
        "--",
    ];
    let answer = Git::new(here, &asked).text()?;
    let Some(entry) = read_move(answer.as_bytes()) else {
        return Ok(None);
    };
    let trees = trees(here)?;
    let made_in = maker(here, &entry, &said_in(&entry.says), &trees)?.map(|tree| tree.path.clone());
    Ok(Some(Taken {
        says: entry.says,
        made_in,
    }))
}

fn moves_of(tree: &Path, of: &str) -> anyhow::Result<Vec<Move>> {
    let asked = [
        "log",
        "--walk-reflogs",
        "--no-show-signature",
        "--no-patch",
        "-z",
        "--date=raw",
        "--format=%H%x1f%P%x1f%gd%x1f%gs",
        of,
        "--",
    ];
    let answer = Git::new(tree, &asked).bytes()?;
    Ok(fields(&answer).filter_map(read_move).collect())
}

fn read_move(line: &[u8]) -> Option<Move> {
    let line = String::from_utf8_lossy(line);
    let mut parts = line.splitn(4, BETWEEN_PARTS);
    let to = parts.next()?.to_owned();
    let parent = parts.next()?.split(' ').next()?.to_owned();
    let (_, date) = parts.next()?.rsplit_once("@{")?;
    Some(Move {
        to,
        parent,
        at: date.split(' ').next()?.parse().ok()?,
        says: parts.next()?.to_owned(),
    })
}

fn trees(here: &Path) -> anyhow::Result<Vec<Tree>> {
    let listed = match trees_of(here) {
        Err(unclear) if is_an_unclear_list(&unclear) => return Ok(Vec::new()),
        listed => listed?,
    };
    let mut trees: Vec<Tree> = listed
        .into_iter()
        .map(|tree| Tree {
            path: tree.path.canonicalize().unwrap_or(tree.path),
            branch: tree
                .branch
                .and_then(|name| Some(name.strip_prefix("refs/heads/")?.to_owned())),
            moves: Vec::new(),
        })
        .collect();
    let here = here.canonicalize()?;
    if !trees.iter().any(|tree| tree.path == here)
        && let Some(main) = trees.first_mut()
    {
        main.path = here;
    }
    trees.retain(|tree| tree.path.is_dir());
    for tree in &mut trees {
        tree.moves = moves_of(&tree.path, "HEAD").unwrap_or_default();
    }
    Ok(trees)
}

fn said_in(message: &str) -> On {
    let named = BEGINS_THE_MESSAGE
        .iter()
        .find_map(|begins| message.strip_prefix(begins))
        .and_then(|rest| rest.split_once(':'));
    match named {
        Some((ON_NO_BRANCH, _)) => On::NoBranch,
        Some((branch, _)) => On::Branch(branch.to_owned()),
        None => On::NotSaid,
    }
}

fn is_called(branch: &str, said: &str) -> bool {
    let as_git_before_2_36_shortens_it = branch.rsplit('/').next();
    branch == said || as_git_before_2_36_shortens_it == Some(said)
}

pub fn every_file_in(here: &Path, entry: &Entry) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = files_put_away(here, &format!("{}^1", entry.id), &entry.id)?;
    let untracked = format!("{}{HOLDS_THE_UNTRACKED}", entry.id);
    let any = Git::new(here, &["rev-parse", "--verify", "--quiet", &untracked]);
    if any.bytes_or_none_at_exit_1()?.is_some() {
        let asked = [
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            "--full-tree",
            &untracked,
        ];
        files.extend(fields(&Git::new(here, &asked).bytes()?).map(path_of));
    }
    Ok(files)
}

fn files_put_away(here: &Path, base: &str, entry: &str) -> anyhow::Result<Vec<PathBuf>> {
    let asked = [
        "diff-tree",
        "-r",
        "-z",
        "--name-only",
        "--no-renames",
        base,
        entry,
    ];
    let answer = Git::new(here, &asked).bytes()?;
    Ok(fields(&answer).map(path_of).collect())
}

fn maker<'t>(
    here: &Path,
    entry: &Move,
    on: &On,
    trees: &'t [Tree],
) -> anyhow::Result<Option<&'t Tree>> {
    let at_its_base: Vec<&Tree> = trees
        .iter()
        .filter(|tree| tree.may_have_been_at(&entry.parent, entry.at))
        .collect();
    let on_its_branch: Vec<&Tree> = at_its_base
        .iter()
        .copied()
        .filter(|tree| tree.was_on(on, entry.at).is_some())
        .collect();
    if matches!(on, On::Branch(_))
        && let [tree] = on_its_branch[..]
        && tree.was_on(on, entry.at).as_ref() == Some(on)
    {
        return Ok(Some(tree));
    }
    let possible = if on_its_branch.is_empty() {
        at_its_base
    } else {
        on_its_branch
    };
    if possible.is_empty() {
        return Ok(None);
    }
    let files = files_put_away(here, &entry.parent, &entry.to)?;
    let cleared: Vec<(i64, &Tree)> = possible
        .into_iter()
        .filter_map(|tree| Some((tree.cleared_after(entry, &files)?, tree)))
        .collect();
    let soonest = cleared.iter().map(|(delay, _)| *delay).min();
    Ok(only(
        cleared
            .into_iter()
            .filter(|(delay, _)| Some(*delay) == soonest)
            .map(|(_, tree)| tree),
    ))
}

fn only<T>(mut all: impl Iterator<Item = T>) -> Option<T> {
    let first = all.next()?;
    all.next().is_none().then_some(first)
}

impl Tree {
    fn may_have_been_at(&self, commit: &str, at: i64) -> bool {
        let in_that_second = self.moves.iter().filter(|moved| moved.at == at);
        let before = self.moves.iter().find(|moved| moved.at < at);
        self.moves.is_empty() || in_that_second.chain(before).any(|moved| moved.to == commit)
    }

    fn was_on(&self, said: &On, at: i64) -> Option<On> {
        let left = |moved: &Move| {
            let (from, _) = moved
                .says
                .strip_prefix(LEAVES_A_BRANCH)?
                .rsplit_once(" to ")?;
            let is_a_commit = from.len() >= 40 && from.chars().all(|c| c.is_ascii_hexdigit());
            Some((!is_a_commit).then(|| from.to_owned()))
        };
        let next_left = self
            .moves
            .iter()
            .rev()
            .filter(|moved| moved.at > at)
            .find_map(left);
        let in_that_second = self.moves.iter().filter(|moved| moved.at == at);
        in_that_second
            .filter_map(left)
            .chain([next_left.unwrap_or_else(|| self.branch.clone())])
            .find_map(|was_on| match (said, was_on) {
                (On::Branch(said), Some(branch)) => {
                    is_called(&branch, said).then_some(On::Branch(branch))
                }
                (On::NoBranch, None) => Some(On::NoBranch),
                _ => None,
            })
    }

    fn cleared_after(&self, entry: &Move, files: &[PathBuf]) -> Option<i64> {
        let moved = self
            .moves
            .iter()
            .filter(|moved| moved.says == CLEARS_THE_TREE_AFTER_A_STASH && moved.to == entry.parent)
            .map(|moved| moved.at - entry.at)
            .filter(|delay| *delay >= 0);
        let written = files
            .iter()
            .filter_map(|file| self.path.join(file).symlink_metadata().ok())
            .map(|metadata| metadata.mtime() - entry.at)
            .filter(|delay| *delay >= -FILE_CLOCK_MAY_LAG_SECONDS);
        moved
            .chain(written)
            .map(|delay| delay.max(0))
            .filter(|delay| *delay <= LONGEST_CLEARING_SECONDS)
            .min()
    }
}
