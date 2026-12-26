use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::file_versions::{FileVersions, changed_versions};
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
    for versions in changed_versions(dir, base, candidate, is_rust)? {
        let FileVersions {
            file,
            before,
            after,
        } = versions?;
        let before = tests_seen(&file, &before.unwrap_or_default());
        match after {
            Some(after) => new.extend(tests_seen(&file, &after)),
            None if before.is_empty() => {}
            None => changes.removed_files.push(RemovedFile {
                file,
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
