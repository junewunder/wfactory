use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use wf::first_look::WorkTree;

use crate::guide::Guide;

pub const FOLDER: &str = "guides";
const EXTENSION: &str = "md";

#[derive(Debug)]
pub struct InCheckout {
    pub guides: Vec<Guide>,
    pub faults: Vec<String>,
}

pub fn in_checkout(root: &Path) -> anyhow::Result<InCheckout> {
    let tree = tree_around(root)?;
    let mut found = InCheckout {
        guides: Vec::new(),
        faults: Vec::new(),
    };
    for file in files_in(&tree)?
        .iter()
        .filter(|file| is_a_guides_file(file))
    {
        match read(tree.folder(), file) {
            Ok(guide) => found.guides.push(guide),
            Err(faults) => found.faults.extend(
                faults
                    .iter()
                    .map(|fault| format!("{}: {fault}", file.display())),
            ),
        }
    }
    found.faults.extend(names_given_twice(&found.guides));
    Ok(found)
}

pub fn tree_around(root: &Path) -> anyhow::Result<WorkTree> {
    WorkTree::around(root).with_context(|| format!("{} is in no git checkout", root.display()))
}

pub fn files_in(tree: &WorkTree) -> anyhow::Result<Vec<PathBuf>> {
    let listed = tree.git(
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
        None,
        None,
    )?;
    let files: BTreeSet<PathBuf> = listed
        .split(|byte| *byte == 0)
        .map(|file| PathBuf::from(OsStr::from_bytes(file)))
        .filter(|file| tree.folder().join(file).is_file())
        .collect();
    Ok(files.into_iter().collect())
}

pub fn file_of(name: &str) -> PathBuf {
    Path::new(FOLDER).join(format!("{name}.{EXTENSION}"))
}

pub fn has_one_for_the_finish() -> bool {
    std::env::current_dir()
        .map_err(anyhow::Error::from)
        .and_then(|here| in_checkout(&here))
        .is_ok_and(|found| found.guides.iter().any(|guide| guide.finished.is_some()))
}

fn names_given_twice(guides: &[Guide]) -> Vec<String> {
    let mut first: BTreeMap<&str, &Path> = BTreeMap::new();
    let mut faults = Vec::new();
    for guide in guides {
        if let Some(other) = first.get(guide.name.as_str()) {
            faults.push(format!(
                "{}: {} has the same name, and a session that got one is not given the other: rename one",
                guide.file().display(),
                other.display()
            ));
        } else {
            first.insert(&guide.name, guide.file());
        }
    }
    faults
}

pub fn above<'path>(top: &Path, paths: impl IntoIterator<Item = &'path Path>) -> Vec<Guide> {
    let folders: BTreeSet<&Path> = paths
        .into_iter()
        .flat_map(|path| path.ancestors().skip(1))
        .collect();
    let mut nearest_first: Vec<&Path> = folders.into_iter().collect();
    nearest_first.sort_by_key(|folder| Reverse(folder.components().count()));
    nearest_first
        .into_iter()
        .flat_map(|folder| whole_ones_in(top, &folder.join(FOLDER)))
        .collect()
}

fn whole_ones_in(top: &Path, folder: &Path) -> Vec<Guide> {
    let Ok(entries) = top.join(folder).read_dir() else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| Some(folder.join(entry.ok()?.file_name())))
        .filter(|file| is_a_guides_file(file))
        .collect();
    files.sort_unstable();
    files
        .iter()
        .filter_map(|file| read(top, file).ok())
        .collect()
}

pub fn is_a_guides_file(file: &Path) -> bool {
    file.extension().is_some_and(|found| found == EXTENSION)
        && file
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|folder| folder == FOLDER)
}

fn read(top: &Path, file: &Path) -> Result<Guide, Vec<String>> {
    let text = std::fs::read_to_string(top.join(file))
        .map_err(|error| vec![format!("it cannot be read: {error}")])?;
    Guide::read(file, &text)
}
