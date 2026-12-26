use std::path::Path;

use crate::git::{Git, ToolError};

const UNCOMMITTED: [&str; 7] = [
    "--no-optional-locks",
    "status",
    "--porcelain=v1",
    "-z",
    "--no-renames",
    "--untracked-files=normal",
    "--ignore-submodules=dirty",
];
const STATUS_LETTERS_AND_A_SPACE: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeAtStart {
    pub commit: String,
    pub uncommitted: Vec<String>,
}

impl TreeAtStart {
    pub fn of(git: &Git<'_>, dir: &Path) -> Option<TreeAtStart> {
        read(git, dir)
            .inspect_err(|error| {
                tracing::warn!(name: "session.tree_at_start_unread", why = %error, "session.tree_at_start_unread");
            })
            .ok()
    }

    pub fn uncommitted(&self) -> String {
        serde_json::Value::from(self.uncommitted.clone()).to_string()
    }
}

fn read(git: &Git<'_>, dir: &Path) -> Result<TreeAtStart, ToolError> {
    let commit = git.head(dir)?;
    let listed = git.bytes(dir, &UNCOMMITTED, None)?;
    Ok(TreeAtStart {
        commit,
        uncommitted: String::from_utf8_lossy(&listed)
            .split('\0')
            .filter_map(|entry| entry.get(STATUS_LETTERS_AND_A_SPACE..))
            .map(str::to_owned)
            .collect(),
    })
}
