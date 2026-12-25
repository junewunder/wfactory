use std::path::{Path, PathBuf};

use lane::PastSession;
use serde::Serialize;
use store::Store;
use tracker::UnitId;

#[derive(Debug, Serialize)]
struct OpenedPullRequest {
    number: u64,
    url: String,
}

#[derive(Debug, Serialize)]
struct Branch {
    name: String,
    commit: String,
}

#[derive(Debug, Serialize)]
pub(super) struct Whereabouts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pull_request: Option<OpenedPullRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<Branch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_tree: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_session_output: Option<PathBuf>,
}

impl Whereabouts {
    pub(super) fn of(
        store: &Store,
        state_dir: &Path,
        unit: UnitId,
        sessions: &[PastSession],
    ) -> anyhow::Result<Whereabouts> {
        let state_dir = std::path::absolute(state_dir)?;
        let pull_request =
            tracker::last_pull_request(store.sql()?, unit)?.map(|opened| OpenedPullRequest {
                number: opened.number,
                url: opened.url,
            });
        let work_tree = newest_work_tree(&state_dir, unit);
        let name = lane::unit_branch(store, unit)?;
        let branch = newest_commit(&name, work_tree.as_deref(), &state_dir)
            .map(|commit| Branch { name, commit });
        Ok(Whereabouts {
            pull_request,
            branch,
            work_tree,
            last_session_output: last_output(sessions),
        })
    }

    pub(super) fn lines(&self) -> impl Iterator<Item = String> {
        [
            self.pull_request
                .as_ref()
                .map(|opened| format!("pull request: {}", opened.url)),
            self.branch
                .as_ref()
                .map(|branch| format!("branch: {} at {}", branch.name, branch.commit)),
            self.work_tree
                .as_ref()
                .map(|path| format!("work tree: {}", path.display())),
            self.last_session_output
                .as_ref()
                .map(|path| format!("last session's output: {}", path.display())),
        ]
        .into_iter()
        .flatten()
    }
}

fn newest_work_tree(state_dir: &Path, unit: UnitId) -> Option<PathBuf> {
    std::fs::read_dir(state_dir.join(lane::WORK_DIR))
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let (of, attempt) = lane::work_tree_of(entry.file_name().to_str()?)?;
            (of == unit && entry.path().is_dir()).then(|| (attempt, entry.path()))
        })
        .max()
        .map(|(_, path)| path)
}

fn newest_commit(branch: &str, work_tree: Option<&Path>, state_dir: &Path) -> Option<String> {
    let commit_in = |dir: &Path| {
        crate::checks::resolve(dir, &format!("refs/heads/{branch}"))
            .ok()
            .flatten()
    };
    work_tree
        .into_iter()
        .chain([state_dir])
        .find_map(commit_in)
        .or_else(|| commit_in(&crate::logging::git_toplevel()?))
}

fn last_output(sessions: &[PastSession]) -> Option<PathBuf> {
    sessions
        .iter()
        .rfind(|ran| ran.output.is_some() || ran.by_the_owners_session)?
        .output
        .as_ref()
        .filter(|output| !output.gone)
        .map(|output| output.path.clone())
}
