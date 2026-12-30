use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

pub const OLDEST_GIT: (u32, u32) = (2, 34);

pub const LISTS_TREES: [&str; 3] = ["worktree", "list", "--porcelain"];

const TREE: &[u8] = b"worktree ";
const HEAD: &[u8] = b"HEAD ";
const BRANCH: &[u8] = b"branch ";
const LOCKED: &[u8] = b"locked";
const BARE: &[u8] = b"bare";

pub fn absolute<'a>(asks: &[&'a str]) -> Vec<&'a str> {
    [&["rev-parse", "--path-format=absolute"], asks].concat()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListedTree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub is_bare: bool,
    pub locked: Option<String>,
}

pub fn listed_trees(porcelain: &[u8]) -> Vec<ListedTree> {
    let mut trees = Vec::new();
    let mut lines = porcelain.split(|byte| *byte == b'\n');
    while let Some(line) = lines.next() {
        let Some(begins) = line.strip_prefix(TREE) else {
            continue;
        };
        let mut path = begins.to_vec();
        let mut tree = ListedTree::default();
        for line in lines.by_ref() {
            if line == BARE {
                tree.is_bare = true;
                break;
            }
            if let Some(commit) = commit_in(line) {
                let is_born = commit.bytes().any(|digit| digit != b'0');
                tree.head = is_born.then_some(commit);
                break;
            }
            path.push(b'\n');
            path.extend(line);
        }
        tree.path = PathBuf::from(OsStr::from_bytes(&path));
        for line in lines.by_ref().take_while(|line| !line.is_empty()) {
            if let Some(branch) = line.strip_prefix(BRANCH) {
                tree.branch = Some(text(branch));
            } else if let Some(why) = line.strip_prefix(LOCKED) {
                tree.locked = Some(text(&unquoted(why.strip_prefix(b" ").unwrap_or(why))));
            }
        }
        trees.push(tree);
    }
    trees
}

fn commit_in(line: &[u8]) -> Option<String> {
    let commit = line.strip_prefix(HEAD)?;
    let is_a_commit = !commit.is_empty() && commit.iter().all(u8::is_ascii_hexdigit);
    is_a_commit.then(|| text(commit))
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
