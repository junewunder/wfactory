use std::ffi::OsStr;
use std::path::Path;

use anyhow::Context;

use crate::git::{self, GIT_DIR};
use crate::materialize::REPO_DIR;
use crate::removal::remove;
use crate::trial::{PROGRAMS_DIR, STATE_DIR};

const HANDED_IN_REF: &str = "refs/trial/handed-in";
const EVIDENCE_IN_STATE: [&str; 2] = [lane::JOBS_DIR, lane::PROMPTS_DIR];

pub fn keep_only_evidence(
    case: &Path,
    world: &Path,
    handed_in: Option<&str>,
) -> anyhow::Result<()> {
    let repo = world.join(REPO_DIR);
    if let Some(commit) = handed_in {
        git::keep_without_a_work_tree(&repo, HANDED_IN_REF, commit)?;
    }
    let state = world.join(STATE_DIR);
    if state.is_dir() {
        remove_directories_but(&state, &EVIDENCE_IN_STATE)?;
    }
    if handed_in.is_some() {
        remove_all_but(&repo, GIT_DIR)?;
        git::forget_linked_trees(&repo)?;
        remove_directories_but(world, &[STATE_DIR, PROGRAMS_DIR, REPO_DIR])?;
    } else {
        remove_directories_but(world, &[STATE_DIR, PROGRAMS_DIR])?;
    }
    if case.is_dir() {
        remove_directories_but(case, &[crate::ASSIGNMENT_DIR])?;
    }
    Ok(())
}

fn remove_directories_but(dir: &Path, kept: &[&str]) -> anyhow::Result<()> {
    remove_where(dir, |name, is_dir| {
        is_dir && !kept.iter().any(|kept| name == *kept)
    })
}

fn remove_all_but(dir: &Path, kept: &str) -> anyhow::Result<()> {
    remove_where(dir, |name, _| name != kept)
}

fn remove_where(dir: &Path, goes: impl Fn(&OsStr, bool) -> bool) -> anyhow::Result<()> {
    let listed = || format!("cannot list {}", dir.display());
    for entry in std::fs::read_dir(dir).with_context(listed)? {
        let entry = entry.with_context(listed)?;
        let is_dir = entry.file_type().with_context(listed)?.is_dir();
        if !goes(&entry.file_name(), is_dir) {
            continue;
        }
        let path = entry.path();
        match is_dir {
            true => remove(&path),
            false => std::fs::remove_file(&path),
        }
        .with_context(|| format!("cannot remove {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_world_that_lost_its_state_still_gives_back_its_repository() {
        let place = tempfile::tempdir().unwrap();
        let world = place.path().join("world");
        std::fs::create_dir_all(world.join(REPO_DIR).join("target")).unwrap();

        keep_only_evidence(&place.path().join("case"), &world, None).unwrap();

        assert_eq!(std::fs::read_dir(&world).unwrap().count(), 0);
    }
}
