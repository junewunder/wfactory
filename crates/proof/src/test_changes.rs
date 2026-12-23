use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::git;
use crate::new_tests::is_rust;
use crate::rust_source::{TestFunction, test_functions};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestAt {
    pub file: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    pub from: TestAt,
    pub to: TestAt,
}

struct Found {
    at: TestAt,
    function: TestFunction,
}

impl Found {
    fn all_in(file: &str, source: &str) -> Vec<Found> {
        test_functions(source)
            .into_iter()
            .map(|function| Found {
                at: TestAt {
                    file: file.to_owned(),
                    name: function.name.clone(),
                },
                function,
            })
            .collect()
    }

    fn own_name(&self) -> &str {
        self.at
            .name
            .rsplit_once("::")
            .map_or(self.at.name.as_str(), |(_, own)| own)
    }
}

const LIKEST_FIRST: [fn(&Found, &Found) -> bool; 6] = [
    |old, new| old.at == new.at && old.function == new.function,
    |old, new| old.at == new.at && old.function.code == new.function.code,
    |old, new| old.at == new.at,
    |old, new| old.function.code == new.function.code,
    |old, new| old.at.name == new.at.name,
    |old, new| old.own_name() == new.own_name(),
];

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
        let before = Found::all_in(&file, &source(&change.base)?.unwrap_or_default());
        match source(&change.candidate)? {
            Some(after) => new.extend(Found::all_in(&file, &after)),
            None if before.is_empty() => {}
            None => changes.removed_files.push(RemovedFile {
                file: file.into_owned(),
                tests: before.len(),
            }),
        }
        old.extend(before);
    }
    for alike in LIKEST_FIRST {
        let mut unpaired = Vec::new();
        for test in old {
            let Some(at) = new.iter().position(|new| alike(&test, new)) else {
                unpaired.push(test);
                continue;
            };
            let now = new.remove(at);
            if now.function.ignored && !test.function.ignored {
                changes.newly_ignored.push(now.at.clone());
            }
            if now.at != test.at {
                changes.moved.push(Moved {
                    from: test.at,
                    to: now.at,
                });
            }
        }
        old = unpaired;
    }
    changes.removed = old.into_iter().map(|test| test.at).collect();
    Ok(changes)
}
