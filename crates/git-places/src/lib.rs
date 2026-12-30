use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

pub const OLDEST_GIT: (u32, u32) = (2, 34);
pub const OLDEST_GIT_FOR_LANES: (u32, u32) = (2, 38);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitVersion {
    shown: String,
    major_and_minor: (u32, u32),
}

impl GitVersion {
    pub fn said_by(answer: &str) -> Option<GitVersion> {
        let shown = answer
            .strip_prefix("git version ")?
            .split_whitespace()
            .next()?;
        let mut numbers = shown.split('.').map_while(|part| part.parse().ok());
        Some(GitVersion {
            major_and_minor: (numbers.next()?, numbers.next()?),
            shown: shown.to_owned(),
        })
    }

    pub fn is_before(&self, oldest: (u32, u32)) -> bool {
        self.major_and_minor < oldest
    }
}

impl std::fmt::Display for GitVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.shown)
    }
}

pub const LISTS_TREES: [&str; 3] = ["worktree", "list", "--porcelain"];

const TREE: &[u8] = b"worktree ";
const HEAD: &[u8] = b"HEAD ";
const BRANCH: &[u8] = b"branch ";
const LOCKED: &[u8] = b"locked";
const BARE: &[u8] = b"bare";
const DETACHED: &[u8] = b"detached";
const PRUNABLE: &[u8] = b"prunable";
const DIGITS_OF_A_COMMIT: [usize; 2] = [40, 64];

const ASKS_FOR_ABSOLUTE_PATHS: [&str; 2] = ["rev-parse", "--path-format=absolute"];
pub const BLANK_IN_A_SCRIPT: &str = "@REV_PARSE_ABSOLUTE@";

pub fn absolute<'a>(asks: &[&'a str]) -> Vec<&'a str> {
    [&ASKS_FOR_ABSOLUTE_PATHS, asks].concat()
}

pub fn filled_in(script: &str) -> String {
    script.replace(BLANK_IN_A_SCRIPT, &ASKS_FOR_ABSOLUTE_PATHS.join(" "))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListedTree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub is_bare: bool,
    pub locked: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UnclearTrees {
    #[error(
        "git's list of work trees can be read in two ways, since the folder {folder:?} is named like a part of such a list: give that folder another name, then run git worktree repair in each work tree below it"
    )]
    NamedLikeTheList { folder: PathBuf },
    #[error("git's list of work trees cannot be read from this line on: {line:?}")]
    NotRead { line: String },
}

pub fn listed_trees(porcelain: &[u8]) -> Result<Vec<ListedTree>, UnclearTrees> {
    let lines: Vec<&[u8]> = porcelain.split(|byte| *byte == b'\n').collect();
    let mut trees = Vec::new();
    let mut begins = 0;
    while !is_the_end(&lines[begins..]) {
        let not_read = || UnclearTrees::NotRead {
            line: text(lines[begins]),
        };
        let first = lines[begins].strip_prefix(TREE).ok_or_else(not_read)?;
        let (path_ends, tree, next) = (begins + 1..lines.len())
            .find_map(|at| {
                let (tree, read) = attributes(&lines[at..])?;
                Some((at, tree, at + read))
            })
            .ok_or_else(not_read)?;
        let path_until = |end: usize| {
            let mut path = first.to_vec();
            for line in &lines[begins + 1..end] {
                path.push(b'\n');
                path.extend(*line);
            }
            path
        };
        if !is_the_end(&lines[next..]) {
            let mut longer = path_until(next);
            longer.push(b'\n');
            longer.extend(TREE);
            let folder = path_of(&longer);
            if folder.symlink_metadata().is_ok() {
                return Err(UnclearTrees::NamedLikeTheList { folder });
            }
        }
        trees.push(ListedTree {
            path: path_of(&path_until(path_ends)),
            ..tree
        });
        begins = next;
    }
    Ok(trees)
}

fn attributes(lines: &[&[u8]]) -> Option<(ListedTree, usize)> {
    let (first, others) = lines.split_first()?;
    let mut tree = ListedTree::default();
    if *first == BARE {
        tree.is_bare = true;
    } else {
        let commit = commit_in(first)?;
        let is_born = commit.bytes().any(|digit| digit != b'0');
        tree.head = is_born.then_some(commit);
    }
    let read = others.iter().take_while(|line| !line.is_empty()).count();
    for line in &others[..read] {
        if let Some(branch) = line.strip_prefix(BRANCH) {
            tree.branch = Some(text(branch));
        } else if let Some(why) = value_of(LOCKED, line) {
            tree.locked = Some(text(&unquoted(why)));
        } else if *line != DETACHED && value_of(PRUNABLE, line).is_none() {
            return None;
        }
    }
    let after = others.get(read + 1..).unwrap_or_default();
    let begins_another = after
        .first()
        .and_then(|line| line.strip_prefix(TREE))
        .is_some_and(|path| path.starts_with(b"/"));
    (is_the_end(after) || begins_another).then_some((tree, lines.len() - after.len()))
}

fn is_the_end(lines: &[&[u8]]) -> bool {
    lines.iter().all(|line| line.is_empty())
}

fn value_of<'a>(label: &[u8], line: &'a [u8]) -> Option<&'a [u8]> {
    let value = line.strip_prefix(label)?;
    if value.is_empty() {
        return Some(value);
    }
    value.strip_prefix(b" ")
}

fn commit_in(line: &[u8]) -> Option<String> {
    let commit = line.strip_prefix(HEAD)?;
    let is_whole = DIGITS_OF_A_COMMIT.contains(&commit.len());
    (is_whole && commit.iter().all(u8::is_ascii_hexdigit)).then(|| text(commit))
}

fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(bytes))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn unquoted(said: &[u8]) -> Vec<u8> {
    let quoted = said
        .strip_prefix(b"\"")
        .and_then(|rest| rest.strip_suffix(b"\""));
    let Some(quoted) = quoted else {
        return said.to_vec();
    };
    let mut plain = Vec::new();
    let mut bytes = quoted.iter().copied();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            plain.push(byte);
            continue;
        }
        plain.extend(match bytes.next() {
            Some(b'a') => Some(7),
            Some(b'b') => Some(8),
            Some(b't') => Some(b'\t'),
            Some(b'n') => Some(b'\n'),
            Some(b'v') => Some(11),
            Some(b'f') => Some(12),
            Some(b'r') => Some(b'\r'),
            Some(first @ b'0'..=b'3') => {
                let digits = bytes.by_ref().take(2);
                Some(digits.fold(first - b'0', |value, digit| {
                    value * 8 + (digit.wrapping_sub(b'0') & 7)
                }))
            }
            other => other,
        });
    }
    plain
}
