use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use harness_file::Glob;
use lane::{Git, MayChange};
use serde::Serialize;

const GIT: Git<'static> = Git::limited_to(Duration::from_secs(5));

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GlobOfNoFile {
    pub file: PathBuf,
    pub line: usize,
    pub key: String,
    pub glob: String,
}

impl GlobOfNoFile {
    pub fn line(&self) -> String {
        format!(
            "{}:{}: {}: {:?} matches no file that git tracks; write paths from the top of the repository, with src/** for every file below src\n",
            self.file.display(),
            self.line,
            self.key,
            self.glob
        )
    }
}

pub fn globs_that_match_no_file(files: &[(PathBuf, &[Glob])]) -> anyhow::Result<Vec<GlobOfNoFile>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let top = crate::logging::git_toplevel().context("no git checkout here")?;
    let listed = GIT.bytes(&top, &["ls-files", "-z"], None)?;
    let listed = String::from_utf8_lossy(&listed);
    let tracked: Vec<&str> = listed.split('\0').filter(|path| !path.is_empty()).collect();
    let mut of_no_file = Vec::new();
    for (file, globs) in files {
        for glob in *globs {
            let matcher = MayChange::new([&glob.pattern])?;
            if !tracked.iter().any(|path| matcher.allows(path)) {
                of_no_file.push(GlobOfNoFile {
                    file: file.clone(),
                    line: glob.line,
                    key: glob.key.clone(),
                    glob: glob.pattern.clone(),
                });
            }
        }
    }
    Ok(of_no_file)
}
