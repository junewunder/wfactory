use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::git::Git;
use crate::{BASE_DIR, Error, LANDING_DIR, Setup, WORK_DIR};

const OLD_WORD: &str = "task";
const OLD_BRANCHES: &str = "refs/heads/wf/task-";

pub(crate) fn refuse_work_under_the_old_spelling(setup: &mut Setup<'_>) -> Result<(), Error> {
    if setup.watched.no_old_spelling_at_start {
        return Ok(());
    }
    let git = Git::limited_to(setup.settings.git_limit);
    let mut commands = Vec::new();
    for dir in [WORK_DIR, LANDING_DIR, BASE_DIR] {
        for (old, new) in old_trees_in(&setup.state_dir.join(dir))? {
            let verb = if old.join(".git").exists() {
                "git worktree move"
            } else {
                "mv"
            };
            commands.push(format!(
                "{verb} {} {}",
                shell_word(&old.to_string_lossy()),
                shell_word(&new.to_string_lossy())
            ));
        }
    }
    let branches = git.run(
        &setup.repo.root,
        &["for-each-ref", "--format=%(refname)", "refs/heads/wf/"],
    )?;
    for branch in branches.lines() {
        if let Some(rest) = branch.strip_prefix(OLD_BRANCHES) {
            commands.push(format!(
                "git branch -m {} {}",
                shell_word(&format!("wf/{OLD_WORD}-{rest}")),
                shell_word(&format!("wf/unit-{rest}"))
            ));
        }
    }
    if commands.is_empty() {
        setup.watched.no_old_spelling_at_start = true;
        return Ok(());
    }
    Err(Error::WorkUnderTheOldSpelling {
        checkout: setup.repo.root.clone(),
        commands: commands.join("\n"),
    })
}

fn old_trees_in(dir: &Path) -> Result<Vec<(PathBuf, PathBuf)>, Error> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(Error::Io {
                what: "read",
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| Error::Io {
            what: "read",
            path: dir.to_path_buf(),
            source,
        })?;
        if let Some(name) = entry.file_name().to_str()
            && let Some(new) = respelled_segment(name)
        {
            found.push((entry.path(), dir.join(new)));
        }
    }
    found.sort();
    Ok(found)
}

pub(crate) fn shell_word(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:@%".contains(c))
    {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

fn respelled_segment(segment: &str) -> Option<String> {
    let rest = segment.strip_prefix(OLD_WORD)?.strip_prefix('-')?;
    let (unit, attempt) = match rest.split_once("-a") {
        Some((unit, attempt)) => (unit, Some(attempt)),
        None => (rest, None),
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(unit) || !attempt.is_none_or(digits) {
        return None;
    }
    Some(format!("unit-{rest}"))
}

pub(crate) fn path_in_the_new_spelling<'de, D>(deserializer: D) -> Result<PathBuf, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let path = PathBuf::deserialize(deserializer)?;
    let respelled = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(respelled_segment);
    Ok(match respelled {
        Some(name) => path.with_file_name(name),
        None => path,
    })
}

pub(crate) fn branch_in_the_new_spelling<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let branch = String::deserialize(deserializer)?;
    let respelled = branch
        .strip_prefix("wf/")
        .and_then(respelled_segment)
        .map(|name| format!("wf/{name}"));
    Ok(respelled.unwrap_or(branch))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::respelled_segment;
    use crate::Workspace;

    #[test]
    fn a_work_tree_and_branch_named_in_the_old_spelling_read_in_the_new_one() {
        assert_eq!(respelled_segment("task-4-a2").as_deref(), Some("unit-4-a2"));
        assert_eq!(respelled_segment("task-4").as_deref(), Some("unit-4"));
        assert_eq!(respelled_segment("task-4x"), None);
        assert_eq!(respelled_segment("tasks"), None);
        let recorded: Workspace = serde_json::from_str(
            r#"{"path":"/state/work/task-3-a1","branch":"wf/task-3","base":"b","head":"h"}"#,
        )
        .unwrap();
        assert_eq!(recorded.path, PathBuf::from("/state/work/unit-3-a1"));
        assert_eq!(recorded.branch, "wf/unit-3");
        let detached: Workspace = serde_json::from_str(
            r#"{"path":"/task-3-a1/landing/x","branch":"HEAD","base":"b","head":"h"}"#,
        )
        .unwrap();
        assert_eq!(detached.path, PathBuf::from("/task-3-a1/landing/x"));
        assert_eq!(detached.branch, "HEAD");
    }
}
