mod removed;

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;

use self::removed::{Repository, Said, candidates};
use crate::logging::{RepositoryMain, STATE_DIR_NAME, worktrees_of};

const MOST_FOLDERS_SHOWN: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FoundBy {
    PullRequest(String),
    OriginalCheckout(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorktreeFolder {
    pub worktree: String,
    pub folder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_and_found_by: Option<FoundBy>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CheckoutFolders {
    pub read: Vec<WorktreeFolder>,
    pub worktrees_without_transcripts: Vec<String>,
    pub worktrees_in_the_state_dir: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_checkout_not_recorded_in: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub may_belong_here: Vec<WorktreeFolder>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed_of_another_repository: Vec<WorktreeFolder>,
    #[serde(skip_serializing_if = "is_zero")]
    pub removed_in_a_state_dir: usize,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde hands skip_serializing_if a reference"
)]
fn is_zero(count: &usize) -> bool {
    *count == 0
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
    let mut found = CheckoutFolders::default();
    let main = match worktrees.main {
        RepositoryMain::Checkout(main) => Some(main),
        RepositoryMain::Bare => None,
        RepositoryMain::Unrecorded { store } => {
            found.main_checkout_not_recorded_in = Some(store.display().to_string());
            None
        }
    };
    let state_dir = state_dir
        .map(Path::to_path_buf)
        .or_else(|| main.as_ref().map(|main| main.join(STATE_DIR_NAME)))
        .map(|dir| resolved(&dir));
    for worktree in main.into_iter().chain(worktrees.linked) {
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
                removed_and_found_by: None,
            }),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                found.worktrees_without_transcripts.push(shown);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(found)
}

pub fn read_checkout(
    state_dir: Option<&Path>,
    checkout: &Path,
    more_folders: &[PathBuf],
) -> anyhow::Result<(CheckoutFolders, Vec<PathBuf>)> {
    let projects = lane::default_projects_dir().with_context(|| {
        format!(
            "cannot find Claude Code's projects directory, since neither {} nor HOME is set: set one, or give only --transcripts DIR in place of --checkout",
            lane::CONFIG_DIR_VAR
        )
    })?;
    let mut found = folders_of(checkout, state_dir, &projects)?;
    found.add_removed(checkout, state_dir, &projects, more_folders)?;
    if more_folders.is_empty() {
        found.refuse_none_read(checkout, &projects)?;
    }
    let read = found.read.iter().map(|read| PathBuf::from(&read.folder));
    let folders = more_folders.iter().cloned().chain(read).collect();
    Ok((found, folders))
}

impl CheckoutFolders {
    fn add_removed(
        &mut self,
        checkout: &Path,
        state_dir: Option<&Path>,
        projects: &Path,
        named: &[PathBuf],
    ) -> anyhow::Result<()> {
        let of_worktrees: BTreeSet<PathBuf> = self
            .read
            .iter()
            .map(|read| &read.worktree)
            .chain(&self.worktrees_without_transcripts)
            .chain(&self.worktrees_in_the_state_dir)
            .map(|worktree| projects.join(lane::project_dir_name(Path::new(worktree))))
            .collect();
        let named: Vec<PathBuf> = named.iter().map(|folder| resolved(folder)).collect();
        let is_known = |folder: &Path| {
            of_worktrees.contains(folder)
                || named
                    .iter()
                    .any(|named| resolved(folder).starts_with(named))
        };
        let state_dir = state_dir.map(resolved);
        let repository = Repository::of(checkout);
        for candidate in candidates(projects, is_known)? {
            if candidate.is_in_a_state_dir(state_dir.as_deref()) {
                self.removed_in_a_state_dir += 1;
                continue;
            }
            let said = candidate.says(&repository)?;
            let mut folder = WorktreeFolder {
                worktree: candidate.directory.display().to_string(),
                folder: candidate.folder.display().to_string(),
                removed_and_found_by: None,
            };
            match said {
                Said::ThisRepository(mark) => {
                    folder.removed_and_found_by = Some(mark);
                    self.read.push(folder);
                }
                Said::AnotherRepository => self.removed_of_another_repository.push(folder),
                Said::Nothing => self.may_belong_here.push(folder),
            }
        }
        Ok(())
    }

    fn unmarked(&self) -> Option<String> {
        (!self.may_belong_here.is_empty()).then(|| {
            format!(
                "may belong here: {}, each a folder of sessions in a directory since removed, with nothing in them that says of which repository; read one too with --transcripts DIR",
                self.may_belong_here.len()
            )
        })
    }

    pub fn refuse_none_read(&self, checkout: &Path, projects: &Path) -> anyhow::Result<()> {
        let unrecorded = self
            .main_checkout_unread()
            .into_iter()
            .chain(self.unmarked())
            .map(|unread| format!("; {unread}"))
            .collect::<String>();
        anyhow::ensure!(
            !self.read.is_empty(),
            "no folder in {} holds a transcript of {} or its worktrees: name a folder with --transcripts DIR{unrecorded}",
            projects.display(),
            checkout.display()
        );
        Ok(())
    }

    fn main_checkout_unread(&self) -> Option<String> {
        self.main_checkout_not_recorded_in.as_ref().map(|store| {
            format!(
                "the main checkout was not found and its sessions are not read, because git does not record where it is in {store}: name the main checkout with --checkout DIR to read it too"
            )
        })
    }

    pub fn human(&self) -> String {
        let mut lines = vec![String::from(if self.read.is_empty() {
            "no transcript folder of the checkout or its worktrees was found"
        } else {
            "transcript folders read:"
        })];
        lines.extend(self.read.iter().map(WorktreeFolder::human));
        lines.extend(self.main_checkout_unread());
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
        if self.removed_in_a_state_dir > 0 {
            lines.push(format!(
                "folders left out because their directory, since removed, was in a state directory: {}",
                self.removed_in_a_state_dir
            ));
        }
        if !self.removed_of_another_repository.is_empty() {
            lines.push(format!(
                "folders left out because their directory was removed and their transcripts name another repository: {}",
                self.removed_of_another_repository.len()
            ));
        }
        if let Some(unmarked) = self.unmarked() {
            lines.push(format!("{unmarked}:"));
            let shown = self.may_belong_here.iter().take(MOST_FOLDERS_SHOWN);
            lines.extend(shown.map(WorktreeFolder::human));
            let more = self
                .may_belong_here
                .len()
                .saturating_sub(MOST_FOLDERS_SHOWN);
            if more > 0 {
                lines.push(format!("  and {more} more, which --json lists"));
            }
        }
        lines.join("\n")
    }
}

impl WorktreeFolder {
    fn human(&self) -> String {
        let found_by = match &self.removed_and_found_by {
            None => String::new(),
            Some(FoundBy::PullRequest(pull_request)) => {
                format!(", since removed, found by its pull request {pull_request}")
            }
            Some(FoundBy::OriginalCheckout(checkout)) => {
                format!(", since removed, found by the checkout it was made from, {checkout}")
            }
        };
        format!(
            "  {} (sessions in {}{found_by})",
            self.folder, self.worktree
        )
    }
}
