use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::io::{Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

const ONLY_AS_ASKED: [&str; 8] = [
    "--literal-pathspecs",
    "--no-optional-locks",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.splitIndex=false",
];
const OWN_INDEX: &str = "GIT_INDEX_FILE";
const NOT_THERE: i32 = 1;
const EMPTY_BLOBS: [&str; 2] = [
    "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
    "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
];
const SUBMODULE: &str = "160000";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub mode: String,
    pub blob: String,
    pub is_in_conflict: bool,
}

pub type Entries = BTreeMap<PathBuf, Entry>;

impl Entry {
    pub fn is_a_submodule(&self) -> bool {
        self.mode == SUBMODULE
    }

    pub fn is_empty(&self) -> bool {
        EMPTY_BLOBS.contains(&self.blob.as_str())
    }
}

pub struct Git<'a> {
    folder: &'a Path,
    index: Option<&'a Path>,
}

impl<'a> Git<'a> {
    pub fn in_folder(folder: &'a Path) -> Git<'a> {
        Git {
            folder,
            index: None,
        }
    }

    pub fn folder(&self) -> &Path {
        self.folder
    }

    pub fn with_index(&self, index: &'a Path) -> Git<'a> {
        Git {
            folder: self.folder,
            index: Some(index),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        for variable in proof::POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        if let Some(index) = self.index {
            command.env(OWN_INDEX, index);
        }
        command
            .args(ONLY_AS_ASKED)
            .args(args)
            .current_dir(self.folder)
            .env("LC_ALL", "C");
        command
    }

    fn ran(&self, args: &[&str], input: &[u8]) -> anyhow::Result<(Option<i32>, Vec<u8>, String)> {
        let mut told = tempfile::tempfile().context("cannot make a file for git to read")?;
        told.write_all(input)
            .and_then(|()| told.rewind())
            .context("cannot write what git is to read")?;
        let output = self
            .command(args)
            .stdin(told)
            .output()
            .with_context(|| format!("cannot run git in {}", self.folder.display()))?;
        let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Ok((output.status.code(), output.stdout, said))
    }

    fn failed(&self, args: &[&str], said: &str) -> anyhow::Error {
        anyhow::anyhow!(
            "git {} in {} failed: {said}",
            args.join(" "),
            self.folder.display()
        )
    }

    pub fn told(&self, args: &[&str], input: &[u8]) -> anyhow::Result<Vec<u8>> {
        match self.ran(args, input)? {
            (Some(0), answer, _) => Ok(answer),
            (_, _, said) => Err(self.failed(args, &said)),
        }
    }

    pub fn bytes(&self, args: &[&str]) -> anyhow::Result<Vec<u8>> {
        self.told(args, b"")
    }

    pub fn text(&self, args: &[&str]) -> anyhow::Result<String> {
        let answer = self.bytes(args)?;
        Ok(String::from_utf8_lossy(&answer).trim().to_owned())
    }

    pub fn commit_at(&self, revision: &str) -> anyhow::Result<Option<String>> {
        let revision = format!("{revision}^{{commit}}");
        let args = ["rev-parse", "--verify", "--quiet", &revision];
        match self.ran(&args, b"")? {
            (Some(0), answer, _) => Ok(Some(String::from_utf8_lossy(&answer).trim().to_owned())),
            (Some(NOT_THERE), ..) => Ok(None),
            (_, _, said) => Err(self.failed(&args, &said)),
        }
    }

    pub fn is_reached_from(&self, tip: &str, commit: &str) -> anyhow::Result<bool> {
        let args = ["merge-base", "--is-ancestor", commit, tip];
        match self.ran(&args, b"")? {
            (Some(0), ..) => Ok(true),
            (Some(NOT_THERE), ..) => Ok(false),
            (_, _, said) => Err(self.failed(&args, &said)),
        }
    }

    pub fn heeds_modes(&self) -> anyhow::Result<bool> {
        let asked = [
            "config",
            "--type=bool",
            "--default=true",
            "--get",
            "core.fileMode",
        ];
        Ok(self.text(&asked)? == "true")
    }

    pub fn entries_in_the_index(&self, wanted: &HashSet<&Path>) -> anyhow::Result<Entries> {
        entries(
            &self.bytes(&["ls-files", "--stage", "-z"])?,
            wanted,
            |head| {
                let [mode, blob, stage] = head[..] else {
                    return None;
                };
                Some((mode, blob, stage != "0"))
            },
        )
    }

    pub fn entries_at(&self, commit: &str, wanted: &HashSet<&Path>) -> anyhow::Result<Entries> {
        entries(
            &self.bytes(&["ls-tree", "-r", "-z", "--full-tree", commit])?,
            wanted,
            |head| {
                let [mode, _, blob] = head[..] else {
                    return None;
                };
                Some((mode, blob, false))
            },
        )
    }
}

fn entries(
    answer: &[u8],
    wanted: &HashSet<&Path>,
    read: impl for<'a> Fn(&[&'a str]) -> Option<(&'a str, &'a str, bool)>,
) -> anyhow::Result<Entries> {
    let mut entries = Entries::new();
    for line in parts(answer) {
        let unread = || {
            let line = String::from_utf8_lossy(line);
            format!("cannot read git's line about a file {line:?}")
        };
        let tab = line.iter().position(|byte| *byte == b'\t');
        let (head, path) = line.split_at(tab.with_context(unread)?);
        let path = path_of(&path[1..]);
        if !wanted.contains(path.as_path()) {
            continue;
        }
        let head = std::str::from_utf8(head).with_context(unread)?;
        let head: Vec<&str> = head.split_ascii_whitespace().collect();
        let Some((mode, blob, is_in_conflict)) = read(&head) else {
            bail!(unread());
        };
        let entry = Entry {
            mode: mode.to_owned(),
            blob: blob.to_owned(),
            is_in_conflict,
        };
        entries.insert(path, entry);
    }
    Ok(entries)
}

pub fn parts(answer: &[u8]) -> impl Iterator<Item = &[u8]> {
    answer
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
}

pub fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(bytes))
}

pub fn listed<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Vec<u8> {
    let mut list = Vec::new();
    for path in paths {
        list.extend_from_slice(path.as_os_str().as_bytes());
        list.push(0);
    }
    list
}
