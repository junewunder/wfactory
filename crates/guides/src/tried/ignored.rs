use std::collections::HashMap;
use std::io::{Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use wf::first_look::WorkTree;

const HERE: &[u8] = b"./";
const FIELDS_OF_AN_ANSWER: usize = 4;
const TAKES_BACK: u8 = b'!';
const ONLY_FOLDERS: &[u8] = b"/";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Named {
    pub path: PathBuf,
    pub is_only_removed: bool,
}

pub struct Ignored {
    tree: WorkTree,
    known: HashMap<Named, bool>,
}

impl Ignored {
    pub fn by(tree: WorkTree) -> Ignored {
        Ignored {
            tree,
            known: HashMap::new(),
        }
    }

    pub fn holds(&self, named: &Named) -> bool {
        self.known.get(named).copied().unwrap_or_default()
    }

    pub fn look_up<'n>(&mut self, all: impl IntoIterator<Item = &'n Named>) -> anyhow::Result<()> {
        let mut asked: Vec<(&Named, Vec<u8>)> = Vec::new();
        for named in all {
            if self.known.contains_key(named) {
                continue;
            }
            self.known.insert(named.clone(), false);
            let as_it_is = [HERE, named.path.as_os_str().as_bytes()].concat();
            if named.is_only_removed && !self.tree.folder().join(&named.path).exists() {
                asked.push((named, [as_it_is.as_slice(), ONLY_FOLDERS].concat()));
            }
            asked.push((named, as_it_is));
        }
        let names: Vec<&[u8]> = asked.iter().map(|(_, name)| name.as_slice()).collect();
        let patterns = patterns_that_match(&self.tree, &names)?;
        for ((named, name), pattern) in asked.iter().zip(patterns) {
            let is_asked_as_a_folder = name.ends_with(ONLY_FOLDERS);
            let is_ignored = !pattern.is_empty()
                && !pattern.starts_with(&[TAKES_BACK])
                && (!is_asked_as_a_folder || pattern.ends_with(ONLY_FOLDERS));
            if is_ignored {
                self.known.insert((*named).clone(), true);
            }
        }
        Ok(())
    }
}

fn patterns_that_match(tree: &WorkTree, names: &[&[u8]]) -> anyhow::Result<Vec<Vec<u8>>> {
    let mut patterns: Vec<Vec<u8>> = Vec::new();
    while let Some(rest) = names.get(patterns.len()..).filter(|rest| !rest.is_empty()) {
        patterns.extend(until_one_git_refuses(tree.folder(), rest)?);
        if patterns.len() < names.len() {
            patterns.push(Vec::new());
        }
    }
    Ok(patterns)
}

fn until_one_git_refuses(top: &Path, names: &[&[u8]]) -> anyhow::Result<Vec<Vec<u8>>> {
    let mut input = tempfile::tempfile().context("cannot make a file of paths for git")?;
    let asked = [&[HERE], names].concat().join(&0);
    input
        .write_all(&asked)
        .and_then(|()| input.rewind())
        .context("cannot write the paths for git")?;
    let mut command = Command::new("git");
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    let answer = command
        .args(["check-ignore", "-z", "--verbose", "--non-matching"])
        .arg("--stdin")
        .current_dir(top)
        .stdin(input)
        .output()
        .with_context(|| format!("cannot run git in {}", top.display()))?;
    let fields: Vec<&[u8]> = answer.stdout.split(|byte| *byte == 0).collect();
    let mut patterns = fields
        .as_chunks::<FIELDS_OF_AN_ANSWER>()
        .0
        .iter()
        .map(|[_, _, pattern, _]| pattern.to_vec());
    if patterns.next().is_none() {
        bail!(
            "git cannot tell which files are ignored in {}: {}",
            top.display(),
            String::from_utf8_lossy(&answer.stderr).trim()
        );
    }
    Ok(patterns.collect())
}
