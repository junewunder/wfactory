use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

pub const OBSERVED: &str = "candidate_trees";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trees {
    start: String,
    candidate: String,
}

impl Trees {
    pub fn of(repo: &Path, since: &str, commit: &str) -> Result<Trees, String> {
        Ok(Trees {
            start: tree_of(repo, since)?,
            candidate: tree_of(repo, commit)?,
        })
    }

    pub fn are_the_same(&self) -> bool {
        self.start == self.candidate
    }
}

pub fn question(report: &str) -> String {
    format!(
        "The worker said this is done, but no file changed. Is the issue already done, so you can close it, or does it go back with a requeue whose note says what is missing? The worker's report:\n\n{report}"
    )
}

fn tree_of(repo: &Path, commit: &str) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(repo)
        .args(["rev-parse", "--verify", "--end-of-options"])
        .arg(format!("{commit}^{{tree}}"))
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git cannot read the tree of {commit}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
