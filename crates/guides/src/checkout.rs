use std::collections::BTreeMap;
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
    let tree = WorkTree::around(root)
        .with_context(|| format!("{} is in no git checkout", root.display()))?;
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
    let mut files: Vec<&Path> = listed
        .split(|byte| *byte == 0)
        .map(|file| Path::new(OsStr::from_bytes(file)))
        .filter(|file| is_a_guides_file(file) && tree.folder().join(file).is_file())
        .collect();
    files.sort_unstable();
    files.dedup();
    let mut found = InCheckout {
        guides: Vec::new(),
        faults: Vec::new(),
    };
    for file in files {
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

pub fn above(top: &Path, path: &Path) -> Vec<Guide> {
    path.ancestors()
        .skip(1)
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

fn is_a_guides_file(file: &Path) -> bool {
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
