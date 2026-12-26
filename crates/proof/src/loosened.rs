use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::file_versions::{FileVersions, changed_versions};
use crate::loose_lines::{LineAt, LooseLines, Loosens, may_hold_loose_lines};
use crate::tests_seen::{FileSeen, SwitchedOff, TestAt, TestsCompared, may_hold_tests};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loosened {
    pub removed_files: Vec<TestFileGone>,
    pub removed: Vec<TestAt>,
    pub skipped: Vec<LineAt>,
    pub runs_alone: Vec<LineAt>,
    pub lints_allowed: Vec<LineAt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestFileGone {
    pub file: String,
    pub held: Option<TestsHeld>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestsHeld {
    pub tests: usize,
    pub now_elsewhere: usize,
}

pub fn loosened(dir: &Path, base: &str, candidate: &str) -> anyhow::Result<Loosened> {
    let is_wanted = |path: &Path| may_hold_tests(path) || may_hold_loose_lines(path);
    let (mut old, mut new) = (Vec::new(), Vec::new());
    let mut lines = LooseLines::default();
    let mut sources = BTreeMap::new();
    let mut gone: Vec<(String, usize)> = Vec::new();
    let mut not_read: Vec<(String, u64)> = Vec::new();
    let mut still_held = HashSet::new();
    for versions in changed_versions(dir, base, candidate, is_wanted)? {
        let FileVersions {
            file,
            before,
            after,
        } = versions?;
        let before = before.unwrap_or_default();
        let was = FileSeen::of(&file, &before);
        match &after {
            Some(after) => {
                let is = FileSeen::of(&file, after);
                still_held.extend(is.holds_tests_not_read);
                new.extend(is.tests);
            }
            None if was.tests.is_empty() => {
                not_read.extend(was.holds_tests_not_read.map(|held| (file.clone(), held)));
            }
            None => gone.push((file.clone(), was.tests.len())),
        }
        old.extend(was.tests);
        let after = after.unwrap_or_default();
        lines.extend(LooseLines::between(&file, &before, &after));
        if may_hold_tests(Path::new(&file)) {
            sources.insert(file, after);
        }
    }
    let compared = TestsCompared::between(old, new);
    let mut found = Loosened {
        skipped: compared
            .switched_off
            .iter()
            .filter_map(|switched_off| where_marked(switched_off, &sources, &lines))
            .collect(),
        ..Loosened::default()
    };
    lines.added.retain(|line| {
        line.loosens != Loosens::SkipsATest
            || !found.skipped.iter().any(|at| at.is_the_line_of(&line.at))
    });
    for (file, tests) in gone {
        let lost = compared.removed.iter().filter(|at| at.file == file).count();
        if lost > 0 {
            found.removed_files.push(TestFileGone {
                file,
                held: Some(TestsHeld {
                    tests,
                    now_elsewhere: tests - lost,
                }),
            });
        }
    }
    let not_read = not_read
        .into_iter()
        .filter(|(_, held)| !still_held.contains(held));
    found
        .removed_files
        .extend(not_read.map(|(file, _)| TestFileGone { file, held: None }));
    found.removed = compared
        .removed
        .into_iter()
        .filter(|at| !found.removed_files.iter().any(|gone| gone.file == at.file))
        .collect();
    for line in lines.newly_loose() {
        match line.loosens {
            Loosens::SkipsATest => &mut found.skipped,
            Loosens::RunsOnlyThisTest => &mut found.runs_alone,
            Loosens::AllowsALint => &mut found.lints_allowed,
        }
        .push(line.at);
    }
    found
        .skipped
        .sort_by(|one, other| (&one.file, one.line).cmp(&(&other.file, other.line)));
    found
        .skipped
        .dedup_by(|line, before| line.is_the_line_of(before));
    Ok(found)
}

fn where_marked(
    switched_off: &SwitchedOff,
    sources: &BTreeMap<String, String>,
    lines: &LooseLines,
) -> Option<LineAt> {
    let file = &switched_off.at.file;
    let source = sources.get(file)?;
    let mut marked: Vec<LineAt> = switched_off
        .marked_at
        .iter()
        .map(|at| LineAt::holding(file, source, *at))
        .collect();
    let is_added = |at: &LineAt| lines.added.iter().any(|line| line.at.is_the_line_of(at));
    let which = marked.iter().rposition(is_added);
    match which {
        Some(at) => Some(marked.swap_remove(at)),
        None => marked.pop(),
    }
}
