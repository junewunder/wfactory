use std::path::Path;

use anyhow::Context;

use crate::git;

pub struct FileVersions {
    pub file: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

pub fn changed_versions(
    dir: &Path,
    base: &str,
    candidate: &str,
    is_wanted: fn(&Path) -> bool,
) -> anyhow::Result<impl Iterator<Item = anyhow::Result<FileVersions>>> {
    let changes = git::changes_between(dir, base, candidate)?;
    Ok(changes
        .into_iter()
        .filter(move |change| is_wanted(&change.path))
        .map(move |change| {
            let file = change.path.to_string_lossy().into_owned();
            let source = |side: &git::Side| {
                let content = side
                    .content(dir)
                    .with_context(|| format!("cannot read {file}"))?;
                anyhow::Ok(content.map(|content| String::from_utf8_lossy(&content).into_owned()))
            };
            let (before, after) = (source(&change.base)?, source(&change.candidate)?);
            Ok(FileVersions {
                file,
                before,
                after,
            })
        }))
}
