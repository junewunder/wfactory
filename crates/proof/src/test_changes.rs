use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::git;
use crate::new_tests::is_rust;
use crate::tests_seen::{Moved, TestAt, TestsCompared, tests_seen};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestChanges {
    pub removed_files: Vec<RemovedFile>,
    pub removed: Vec<TestAt>,
    pub newly_ignored: Vec<TestAt>,
    pub moved: Vec<Moved>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedFile {
    pub file: String,
    pub tests: usize,
}

pub fn test_changes(dir: &Path, base: &str, candidate: &str) -> anyhow::Result<TestChanges> {
    let mut changes = TestChanges::default();
    let (mut old, mut new) = (Vec::new(), Vec::new());
    for change in git::changes_between(dir, base, candidate)? {
        if !is_rust(&change.path) {
            continue;
        }
        let file = change.path.to_string_lossy();
        let source = |side: &git::Side| {
            let content = side
                .content(dir)
                .with_context(|| format!("cannot read {file}"))?;
            anyhow::Ok(content.map(|content| String::from_utf8_lossy(&content).into_owned()))
        };
        let before = tests_seen(&file, &source(&change.base)?.unwrap_or_default());
        match source(&change.candidate)? {
            Some(after) => new.extend(tests_seen(&file, &after)),
            None if before.is_empty() => {}
            None => changes.removed_files.push(RemovedFile {
                file: file.into_owned(),
                tests: before.len(),
            }),
        }
        old.extend(before);
    }
    let compared = TestsCompared::between(old, new);
    changes.newly_ignored = compared
        .switched_off
        .into_iter()
        .map(|switched_off| switched_off.at)
        .collect();
    changes.moved = compared.moved;
    changes.removed = compared.removed;
    Ok(changes)
}
