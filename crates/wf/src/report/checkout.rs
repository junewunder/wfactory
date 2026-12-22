use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;

use crate::logging::{STATE_DIR_NAME, main_checkout_of, worktrees_of};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorktreeFolder {
    pub worktree: String,
    pub folder: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CheckoutFolders {
    pub read: Vec<WorktreeFolder>,
    pub worktrees_without_transcripts: Vec<String>,
    pub worktrees_in_the_state_dir: Vec<String>,
}

fn resolved(path: &Path) -> PathBuf {
    path.canonicalize()
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

pub fn folders_of(
    checkout: &Path,
    state_dir: Option<&Path>,
    projects: &Path,
) -> anyhow::Result<CheckoutFolders> {
    let worktrees = worktrees_of(checkout)
        .with_context(|| format!("cannot list the worktrees of {}", checkout.display()))?;
    let state_dir = state_dir
        .map(Path::to_path_buf)
        .or_else(|| {
            main_checkout_of(checkout)
                .ok()
                .map(|main| main.join(STATE_DIR_NAME))
        })
        .map(|dir| resolved(&dir));
    let mut found = CheckoutFolders::default();
    for worktree in worktrees {
        let shown = worktree.display().to_string();
        if state_dir
            .as_ref()
            .is_some_and(|state_dir| resolved(&worktree).starts_with(state_dir))
        {
            found.worktrees_in_the_state_dir.push(shown);
            continue;
        }
        let folder = projects.join(lane::project_dir_name(&worktree));
        match lane::transcript_files(&folder) {
            Ok(_) => found.read.push(WorktreeFolder {
                worktree: shown,
                folder: folder.display().to_string(),
            }),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                found.worktrees_without_transcripts.push(shown);
            }
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::ensure!(
        !found.read.is_empty(),
        "no folder in {} holds a transcript of {} or its worktrees: name a folder with --transcripts DIR",
        projects.display(),
        checkout.display()
    );
    Ok(found)
}

impl CheckoutFolders {
    pub fn human(&self) -> String {
        let mut lines = vec![String::from("transcript folders read:")];
        lines.extend(
            self.read
                .iter()
                .map(|read| format!("  {} (sessions in {})", read.folder, read.worktree)),
        );
        if !self.worktrees_without_transcripts.is_empty() {
            lines.push(String::from("worktrees with no transcripts:"));
            lines.extend(
                self.worktrees_without_transcripts
                    .iter()
                    .map(|worktree| format!("  {worktree}")),
            );
        }
        if !self.worktrees_in_the_state_dir.is_empty() {
            lines.push(format!(
                "worktrees left out because they are in the state directory, whose sessions are in the log: {}",
                self.worktrees_in_the_state_dir.len()
            ));
        }
        lines.join("\n")
    }
}
