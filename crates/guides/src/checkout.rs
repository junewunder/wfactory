use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use wf::first_look::WorkTree;

use crate::guide::{Guide, Keeper, Read};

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
    let files = files_in(&tree)?;
    for file in files.iter().filter(|file| is_a_guides_file(file)) {
        let Read { guides, faults } = read(tree.folder(), file, Keeper::Repo, |document| {
            files
                .iter()
                .any(|seen| seen == document)
                .then_some(())
                .ok_or_else(|| {
                    format!(
                        "git sees no file {}: correct from, or add the file",
                        document.display()
                    )
                })
        });
        found.guides.extend(guides);
        let in_its_file = |fault: &String| format!("{}: {fault}", file.display());
        found.faults.extend(faults.iter().map(in_its_file));
    }
    found.faults.extend(names_given_twice(&found.guides));
    Ok(found)
}

pub fn tree_around(root: &Path) -> anyhow::Result<WorkTree> {
    WorkTree::around(root).with_context(|| format!("{} is in no git checkout", root.display()))
}

pub fn files_in(tree: &WorkTree) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = files_and_links_in(tree)?;
    files.retain(|file| tree.folder().join(file).is_file());
    Ok(files)
}

pub fn files_and_links_in(tree: &WorkTree) -> anyhow::Result<Vec<PathBuf>> {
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
        .filter(|file| {
            let file = tree.folder().join(file);
            file.is_file() || file.is_symlink()
        })
        .collect();
    Ok(files.into_iter().collect())
}

pub fn guides_files_at(tree: &WorkTree, commit: &str) -> anyhow::Result<BTreeMap<PathBuf, String>> {
    let listed = tree.git(&["ls-tree", "-r", "-z", "--full-tree", commit], None, None)?;
    Ok(listed
        .split(|byte| *byte == 0)
        .filter_map(|line| {
            let tab = line.iter().position(|byte| *byte == b'\t')?;
            let file = PathBuf::from(OsStr::from_bytes(&line[tab + 1..]));
            let blob = std::str::from_utf8(&line[..tab]).ok()?.rsplit(' ').next()?;
            is_a_guides_file(&file).then(|| (file, blob.to_owned()))
        })
        .collect())
}

pub fn blob_text(tree: &WorkTree, blob: &str) -> anyhow::Result<String> {
    let text = tree.git(&["cat-file", "blob", blob], None, None)?;
    Ok(String::from_utf8_lossy(&text).into_owned())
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
        let other = *first.entry(&guide.name).or_insert(guide.file());
        if other != guide.file() {
            faults.push(format!(
                "{}: {} has the same name, and a session that got one is not given the other: rename one",
                guide.file().display(),
                other.display()
            ));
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
        .flat_map(|file| read(top, file, Keeper::Repo, |_| Ok(())).guides)
        .collect()
}

pub fn is_a_guides_file(file: &Path) -> bool {
    file.extension().is_some_and(|found| found == EXTENSION)
        && file
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|folder| folder == FOLDER)
}

pub fn has_a_file_of(files: &[PathBuf], name: &str) -> bool {
    files.iter().any(|file| {
        file == Path::new(name)
            || (is_a_guides_file(file) && file.file_stem().is_some_and(|stem| stem == name))
    })
}

pub fn read(
    top: &Path,
    file: &Path,
    keeper: Keeper,
    may_name: impl Fn(&Path) -> Result<(), String>,
) -> Read {
    match std::fs::read_to_string(top.join(file)) {
        Ok(text) => Guide::every_in(file, &text, keeper, |document| {
            may_name(document)?;
            std::fs::read_to_string(top.join(document))
                .map_err(|error| format!("{} cannot be read: {error}", document.display()))
        }),
        Err(error) => Read {
            faults: vec![format!("it cannot be read: {error}")],
            ..Read::default()
        },
    }
}
