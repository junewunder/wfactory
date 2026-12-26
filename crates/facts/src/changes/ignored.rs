use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use lane::{DEFAULT_GIT_LIMIT, Git};
use wf::first_look::WorkTree;

use super::worked::Worked;

const MODE_OF_A_SUBMODULE: &str = "160000 ";

fn submodules(tree: &WorkTree) -> anyhow::Result<Vec<PathBuf>> {
    let listed = tree.git(&["ls-files", "--stage", "-z"], None, None)?;
    Ok(String::from_utf8_lossy(&listed)
        .split('\0')
        .filter(|entry| entry.starts_with(MODE_OF_A_SUBMODULE))
        .filter_map(|entry| Some(PathBuf::from(entry.split_once('\t')?.1)))
        .collect())
}

fn not_behind_a_link(top: &Path, file: &Path) -> PathBuf {
    let mut place = file.to_path_buf();
    loop {
        let folders: Vec<&Path> = place.ancestors().skip(1).collect();
        let first_link = folders
            .into_iter()
            .rev()
            .find(|folder| top.join(folder).is_symlink());
        let Some(link) = first_link else {
            return place;
        };
        let leads_to = top.join(link).canonicalize().ok();
        let inside = leads_to
            .as_deref()
            .and_then(|there| there.strip_prefix(top).ok())
            .zip(place.strip_prefix(link).ok());
        match inside {
            Some((there, below)) => place = there.join(below),
            None => return link.to_path_buf(),
        }
    }
}

pub(super) fn ignored_by_git(
    tree: &WorkTree,
    sessions: &[Worked],
) -> anyhow::Result<BTreeSet<String>> {
    let files: BTreeSet<&str> = sessions
        .iter()
        .flat_map(|worked| &worked.edits)
        .map(|edit| edit.file.as_str())
        .collect();
    if files.is_empty() {
        return Ok(BTreeSet::new());
    }
    let submodules = submodules(tree)?;
    let mut at: BTreeMap<PathBuf, Vec<&str>> = BTreeMap::new();
    for file in files {
        let place = not_behind_a_link(tree.folder(), Path::new(file));
        if !submodules.iter().any(|top| place.starts_with(top)) {
            at.entry(place).or_default().push(file);
        }
    }
    let places: Vec<PathBuf> = at.keys().cloned().collect();
    let ignored = Git::limited_to(DEFAULT_GIT_LIMIT).ignored(tree.folder(), &places)?;
    Ok(at
        .into_iter()
        .filter(|(place, _)| ignored.contains(place))
        .flat_map(|(_, files)| files)
        .map(str::to_owned)
        .collect())
}
