use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use wf::first_look::WorkTree;

use crate::git::Git;

const HEAD: &str = "HEAD";
const LOG_OF_HEAD: &str = "logs/HEAD";
const POINTS_TO: &str = "ref:";
const BRANCHES: &str = "refs/heads/";
const TABLES: &str = "reftable/tables.list";
const ENOUGH_FOR_THE_LAST_MOVE: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Head {
    Branch(String),
    Detached(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub head: Head,
    pub commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sight {
    pub place: Option<Place>,
    pub written: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MayAskGit {
    Yes,
    No,
}

impl Head {
    fn named(line: &str) -> Head {
        match line.strip_prefix(POINTS_TO) {
            Some(name) => {
                let name = name.trim();
                Head::Branch(name.strip_prefix(BRANCHES).unwrap_or(name).to_owned())
            }
            None => Head::Detached(line.to_owned()),
        }
    }
}

impl Sight {
    pub fn of(tree: &WorkTree, may_ask: MayAskGit) -> Option<Sight> {
        let folder = tree.git_folder().ok()?;
        let tables = folder.join(TABLES);
        if tables.is_file() {
            return Some(Sight {
                written: written(&tables)?.0,
                place: match may_ask {
                    MayAskGit::Yes => asked_of_git(tree.folder()),
                    MayAskGit::No => None,
                },
            });
        }
        let (written, line) = written(&folder.join(HEAD))?;
        let head = Head::named(&line);
        let commit = match &head {
            Head::Detached(commit) => Some(commit.clone()),
            Head::Branch(_) => last_commit_in(&folder.join(LOG_OF_HEAD)),
        };
        Some(Sight {
            place: Some(Place { head, commit }),
            written,
        })
    }
}

fn written(file: &Path) -> Option<(String, String)> {
    let mut opened = File::open(file).ok()?;
    let there = opened.metadata().ok()?;
    let mut text = String::new();
    opened.read_to_string(&mut text).ok()?;
    let text = text.trim().to_owned();
    let (inode, second, nano) = (there.ino(), there.mtime(), there.mtime_nsec());
    Some((format!("{inode} {second}.{nano} {text}"), text))
}

fn last_commit_in(log: &Path) -> Option<String> {
    let mut log = File::open(log).ok()?;
    let length = log.metadata().ok()?.len();
    let from = length.saturating_sub(ENOUGH_FOR_THE_LAST_MOVE);
    log.seek(SeekFrom::Start(from)).ok()?;
    let mut end = Vec::new();
    log.read_to_end(&mut end).ok()?;
    let end = String::from_utf8_lossy(&end);
    let commit = end.lines().last()?.split(' ').nth(1)?;
    let is_an_id = commit.len() >= 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_an_id.then(|| commit.to_owned())
}

fn asked_of_git(folder: &Path) -> Option<Place> {
    let commit = Git::new(folder, &["rev-parse", "--verify", "--quiet", HEAD])
        .text()
        .ok();
    let name = Git::new(folder, &["symbolic-ref", "--quiet", HEAD])
        .bytes_or_none_at_exit_1()
        .ok()?;
    let head = match name {
        Some(name) => {
            let name = String::from_utf8_lossy(&name).trim().to_owned();
            Head::Branch(name.strip_prefix(BRANCHES).unwrap_or(&name).to_owned())
        }
        None => Head::Detached(commit.clone()?),
    };
    Some(Place { head, commit })
}
