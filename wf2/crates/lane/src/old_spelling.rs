use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::git::Git;
use crate::{BASE_DIR, Error, LANDING_DIR, Setup, WORK_DIR};

const OLD_WORD: &str = "task";
const OLD_BRANCHES: &str = "refs/heads/wf/task-";

pub(crate) fn refuse_work_under_the_old_spelling(setup: &Setup<'_>) -> Result<(), Error> {
    let git = Git {
        limit: setup.settings.git_limit,
    };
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

fn shell_word(word: &str) -> String {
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

pub(crate) fn names_in_the_new_spelling(value: Value) -> Value {
    map_strings(value, &|text| {
        if !text.contains('/') {
            return text.to_owned();
        }
        text.split('/')
            .map(|segment| respelled_segment(segment).unwrap_or_else(|| segment.to_owned()))
            .collect::<Vec<_>>()
            .join("/")
    })
}

pub(crate) fn words_in_the_new_spelling(value: Value) -> Value {
    map_strings(value, &|text| {
        text.replace(OLD_WORD, "unit")
            .replace("Task", "Unit")
            .replace("TASK", "UNIT")
    })
}

fn map_strings(value: Value, respell: &dyn Fn(&str) -> String) -> Value {
    match value {
        Value::String(text) => Value::String(respell(&text)),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| map_strings(item, respell))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, item)| (key, map_strings(item, respell)))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{names_in_the_new_spelling, respelled_segment, words_in_the_new_spelling};

    #[test]
    fn a_branch_and_a_work_tree_named_in_the_old_spelling_read_in_the_new_one() {
        assert_eq!(respelled_segment("task-4-a2").as_deref(), Some("unit-4-a2"));
        assert_eq!(respelled_segment("task-4").as_deref(), Some("unit-4"));
        assert_eq!(respelled_segment("task-4x"), None);
        assert_eq!(respelled_segment("tasks"), None);
        assert_eq!(
            names_in_the_new_spelling(json!({
                "path": "/state/work/task-3-a1",
                "branch": "wf/task-3",
                "head": "task-3",
                "base": "abc"
            })),
            json!({
                "path": "/state/work/unit-3-a1",
                "branch": "wf/unit-3",
                "head": "task-3",
                "base": "abc"
            })
        );
    }

    #[test]
    fn a_recorded_input_in_the_old_words_reads_as_the_new_ones() {
        assert_eq!(
            words_in_the_new_spelling(
                json!({"prompt": ["Task 3: fix this task", "WF_TASK"], "n": 1})
            ),
            json!({"prompt": ["Unit 3: fix this unit", "WF_UNIT"], "n": 1})
        );
    }
}
