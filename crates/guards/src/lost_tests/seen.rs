use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use proof::{FileSeen, may_hold_tests};
use serde::{Deserialize, Serialize};
use wf::first_look::WorkTree;

use crate::git::{Git, fields, path_of};

const LARGEST_FILE_READ: u64 = 4 * 1024 * 1024;
const HEAD: [&str; 4] = ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"];
const NOT_IN_THE_COMMIT: &str = " missing";

pub type Files = BTreeMap<PathBuf, Option<FileSeen>>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Before {
    files: Files,
    trees: Vec<Tree>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Tree {
    top: PathBuf,
    head: String,
}

pub struct Changed {
    pub before: Files,
    pub now: Files,
}

impl Before {
    pub fn of(files: &[&Path], trees: &[WorkTree]) -> anyhow::Result<Before> {
        let mut before = Before::default();
        for tree in trees {
            let Some(head) = Git::new(tree.folder(), &HEAD).bytes_or_none_at_exit_1()? else {
                continue;
            };
            let tree = Tree {
                top: tree.folder().to_path_buf(),
                head: String::from_utf8_lossy(&head).trim().to_owned(),
            };
            see_each(tree.changed_files()?, &mut before.files)?;
            before.trees.push(tree);
        }
        let named = files.iter().map(|file| file.to_path_buf());
        see_each(named, &mut before.files)?;
        Ok(before)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.trees.is_empty()
    }

    pub fn compared_with_now(self) -> anyhow::Result<Changed> {
        let mut before = self.files;
        let mut now = Files::new();
        see_each(before.keys().cloned(), &mut now)?;
        for tree in &self.trees {
            let others: Vec<PathBuf> = tree
                .changed_files()?
                .into_iter()
                .filter(|file| !before.contains_key(file))
                .collect();
            see_each(others.iter().cloned(), &mut now)?;
            before.extend(tree.at_its_commit(others)?);
        }
        before.retain(|file, was| now.get(file).is_some_and(|is| is != was));
        now.retain(|file, _| before.contains_key(file));
        Ok(Changed { before, now })
    }
}

impl Tree {
    fn changed_files(&self) -> anyhow::Result<BTreeSet<PathBuf>> {
        let changed = [
            "diff",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-relative",
            "--ignore-submodules=all",
            "-z",
            &self.head,
        ];
        let untracked = ["ls-files", "--others", "--exclude-standard", "-z"];
        let mut files = BTreeSet::new();
        for asked in [&changed[..], &untracked[..]] {
            let answer = Git::new(&self.top, asked).bytes()?;
            files.extend(fields(&answer).map(|name| self.top.join(path_of(name))));
        }
        files.retain(|file| may_hold_tests(file));
        Ok(files)
    }

    fn at_its_commit(&self, files: Vec<PathBuf>) -> anyhow::Result<Files> {
        let mut asks = String::new();
        let mut asked = Vec::new();
        for file in files {
            let name = file.strip_prefix(&self.top)?.to_string_lossy().into_owned();
            if !name.contains('\n') {
                asks += &format!("{}:{name}\n", self.head);
                asked.push(file);
            }
        }
        if asked.is_empty() {
            return Ok(Files::new());
        }
        let answer = Git::new(&self.top, &["cat-file", "--batch"])
            .told(asks.as_bytes())?
            .bytes()?;
        let mut rest = answer.as_slice();
        let mut found = Files::new();
        for file in asked {
            let source = next_blob(&mut rest)?;
            let seen = source.map(|source| seen_in(&file, source));
            found.insert(file, seen);
        }
        Ok(found)
    }
}

fn next_blob<'a>(rest: &mut &'a [u8]) -> anyhow::Result<Option<&'a [u8]>> {
    let end = rest
        .iter()
        .position(|byte| *byte == b'\n')
        .context("git told of fewer files than it was asked for")?;
    let line = String::from_utf8_lossy(&rest[..end]);
    *rest = &rest[end + 1..];
    if line.ends_with(NOT_IN_THE_COMMIT) {
        return Ok(None);
    }
    let unread = || format!("cannot read git's line about a file {line:?}");
    let size: usize = line
        .rsplit(' ')
        .next()
        .and_then(|size| size.parse().ok())
        .with_context(unread)?;
    let source = rest.get(..size).with_context(unread)?;
    *rest = rest.get(size + 1..).unwrap_or_default();
    Ok(Some(source))
}

fn see_each(files: impl IntoIterator<Item = PathBuf>, seen: &mut Files) -> anyhow::Result<()> {
    for file in files {
        if !may_hold_tests(&file) || seen.contains_key(&file) {
            continue;
        }
        let unread = || format!("cannot read {}", file.display());
        let is = match file.symlink_metadata() {
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                None
            }
            about => {
                let about = about.with_context(unread)?;
                if !about.is_file() || about.len() > LARGEST_FILE_READ {
                    continue;
                }
                Some(seen_in(&file, &std::fs::read(&file).with_context(unread)?))
            }
        };
        seen.insert(file, is);
    }
    Ok(())
}

fn seen_in(file: &Path, source: &[u8]) -> FileSeen {
    FileSeen::of(&file.to_string_lossy(), &String::from_utf8_lossy(source))
}
