use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, ensure};

use super::case::{Case, FILES};
use crate::checkout::FOLDER;
use crate::document::Named;
use crate::guide::Guide;

const TREE: &str = "tree";
const STATE: &str = "state";
const SET_BY_A_GIT_THAT_STARTED_THIS: [&str; 4] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
];

pub struct Copy {
    _removed_at_the_end: tempfile::TempDir,
    pub tree: PathBuf,
    pub state_dir: PathBuf,
    of_the_guide: Vec<PathBuf>,
}

pub struct Served {
    pub from: PathBuf,
    pub at: PathBuf,
}

pub fn served(guides: &[Guide]) -> Vec<Served> {
    let mut served: Vec<Served> = Vec::new();
    for guide in guides {
        let folder = guide.folder();
        let document = guide
            .from
            .as_deref()
            .and_then(|from| Named::read(from, folder).ok())
            .map(|named| named.path().to_path_buf());
        for from in [guide.file().to_path_buf()].into_iter().chain(document) {
            let at = from.strip_prefix(folder).unwrap_or(&from).to_path_buf();
            if !served.iter().any(|it| it.at == at) {
                served.push(Served { from, at });
            }
        }
    }
    served
}

impl Copy {
    pub fn of(case: &Case, top: &Path, guide: &[Served]) -> anyhow::Result<Copy> {
        let folder = tempfile::Builder::new()
            .prefix("guide-case-")
            .tempdir()
            .context("cannot make a folder for the copy")?;
        let at = folder.path().canonicalize()?;
        let mut copy = Copy {
            _removed_at_the_end: folder,
            tree: at.join(TREE),
            state_dir: at.join(STATE),
            of_the_guide: Vec::new(),
        };
        std::fs::create_dir(&copy.tree)?;
        for file in &case.files {
            put(
                &top.join(&case.folder).join(FILES).join(file),
                &copy.tree.join(file),
            )?;
        }
        for Served { from, at } in guide {
            let at = copy.tree.join(at);
            if !at.exists() {
                put(&top.join(from), &at)?;
                copy.of_the_guide.push(at);
            }
        }
        copy.becomes_a_repository_without_history()?;
        Ok(copy)
    }

    fn becomes_a_repository_without_history(&self) -> anyhow::Result<()> {
        let mut git = Command::new("git");
        git.args(["init", "-q", "--template=", "--initial-branch=main"])
            .current_dir(&self.tree);
        for name in SET_BY_A_GIT_THAT_STARTED_THIS {
            git.env_remove(name);
        }
        let made = git.output().context("cannot run git")?;
        ensure!(
            made.status.success(),
            "git init in the copy failed: {}",
            String::from_utf8_lossy(&made.stderr).trim()
        );
        Ok(())
    }

    pub fn take_out_the_guide(&self) -> anyhow::Result<()> {
        for file in &self.of_the_guide {
            if file.exists() {
                std::fs::remove_file(file)
                    .with_context(|| format!("cannot take out {}", file.display()))?;
            }
        }
        let folder = self.tree.join(FOLDER);
        if folder
            .read_dir()
            .is_ok_and(|mut left| left.next().is_none())
        {
            std::fs::remove_dir(&folder)?;
        }
        Ok(())
    }
}

fn put(from: &Path, to: &Path) -> anyhow::Result<()> {
    let folder = to
        .parent()
        .with_context(|| format!("{} is in no folder", to.display()))?;
    std::fs::create_dir_all(folder)
        .and_then(|()| std::fs::copy(from, to))
        .with_context(|| format!("cannot copy {} to {}", from.display(), to.display()))?;
    Ok(())
}
