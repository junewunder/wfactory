use std::path::Path;

use super::{STACK_LANDER_CONFLICTS_TREE, STACK_LANDER_DIR, STACK_LANDER_TREE, is_a_work_tree};
use crate::git::Git;
use crate::ignored_files::IgnoredFiles;
use crate::{Error, NameGuard};

pub fn remove_stack_lander_builds(_held: &NameGuard, state_dir: &Path) {
    let git = Git::limited_to(crate::DEFAULT_GIT_LIMIT);
    for tree in [STACK_LANDER_TREE, STACK_LANDER_CONFLICTS_TREE] {
        let failed = match remove_builds_in(&git, &state_dir.join(STACK_LANDER_DIR).join(tree)) {
            Ok(None) => continue,
            Ok(Some(removed)) => {
                tracing::info!(name: "stack_lander.gave_back_builds", tree, bytes_freed = removed.bytes_freed, "stack_lander.gave_back_builds");
                removed.failed
            }
            Err(error) => Some(error.to_string()),
        };
        if let Some(why) = failed {
            tracing::warn!(name: "stack_lander.builds_not_given_back", tree, why, "stack_lander.builds_not_given_back");
        }
    }
}

fn remove_builds_in(
    git: &Git,
    tree: &Path,
) -> Result<Option<crate::ignored_files::Removed>, Error> {
    if !is_a_work_tree(git, tree)? {
        return Ok(None);
    }
    let ignored = IgnoredFiles::of(git, tree)?;
    Ok((!ignored.is_empty()).then(|| ignored.remove()))
}
