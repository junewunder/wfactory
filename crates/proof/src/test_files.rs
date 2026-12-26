use std::path::{Path, PathBuf};

use anyhow::Context;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::git;
use crate::other_tests::is_named_like_a_test_file;
use crate::readers::{TOOLS, Tool};

const HAVE_NO_READER: [&str; 36] = [
    "bats", "c", "cc", "clj", "cljs", "cpp", "cs", "cxx", "dart", "elm", "erl", "ex", "exs", "fs",
    "go", "groovy", "hs", "java", "jl", "kt", "kts", "lua", "m", "ml", "mm", "nim", "php", "pl",
    "r", "R", "rb", "scala", "sh", "swift", "vb", "zig",
];
const HOLDS_ONLY_TESTS: &str = "bats";

#[derive(Debug, Clone)]
pub struct TestFiles {
    patterns: Vec<String>,
    set: GlobSet,
}

impl TestFiles {
    pub fn new(patterns: impl IntoIterator<Item = impl Into<String>>) -> anyhow::Result<TestFiles> {
        let patterns: Vec<String> = patterns.into_iter().map(Into::into).collect();
        let mut set = GlobSetBuilder::new();
        for pattern in &patterns {
            let glob = GlobBuilder::new(pattern).literal_separator(true).build();
            set.add(glob.with_context(|| {
                format!("{pattern:?} is no pattern of test files: write one such as e2e/**/*.ts")
            })?);
        }
        Ok(TestFiles {
            patterns,
            set: set.build().context("too many patterns of test files")?,
        })
    }

    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }
}

pub struct ChangedTests {
    pub path: PathBuf,
    pub before: Option<String>,
    pub after: Option<String>,
    pub may_hold_tests: bool,
    tool: usize,
}

impl ChangedTests {
    pub fn is_edited(&self) -> bool {
        self.before.is_some() && self.after.is_some() && self.before != self.after
    }

    pub fn is_read_by(&self, tool: usize) -> bool {
        self.tool == tool
    }
}

pub fn is_kept(path: &Path, named: Option<&TestFiles>) -> bool {
    named.is_some_and(|named| named.set.is_match(path))
        || TOOLS.iter().any(|tool| {
            tool.keeps_beside_tests(path)
                || named.is_none() && tool.reads(path) && tool.finds_by_default(path)
        })
}

pub fn changed_tests(
    top: &Path,
    change: &git::Change,
    named: Option<&TestFiles>,
) -> anyhow::Result<Option<ChangedTests>> {
    let path = &change.path;
    let Some((at, tool)) = TOOLS.iter().enumerate().find(|(_, tool)| tool.reads(path)) else {
        return Ok(None);
    };
    let is_one = match named {
        Some(named) => named.set.is_match(path),
        None => tool.finds_by_default(path),
    };
    if !is_one {
        return Ok(None);
    }
    let text = |side: &git::Side| -> anyhow::Result<Option<String>> {
        let content = side.content(top)?;
        Ok(content.map(|content| String::from_utf8_lossy(&content).into_owned()))
    };
    let (before, after) = (text(&change.base)?, text(&change.candidate)?);
    Ok(Some(ChangedTests {
        may_hold_tests: after
            .as_deref()
            .is_some_and(|after| holds_tests(*tool, path, after)),
        path: path.clone(),
        before,
        after,
        tool: at,
    }))
}

fn holds_tests(tool: &dyn Tool, path: &Path, source: &str) -> bool {
    is_named_like_a_test_file(path) || !tool.tests_in(source).is_empty()
}

pub fn has_no_reader(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| HAVE_NO_READER.iter().any(|one| extension == *one))
}

pub fn is_a_test_file_with_no_reader(path: &Path, named: Option<&TestFiles>) -> bool {
    has_no_reader(path)
        && (is_named_like_a_test_file(path)
            || path
                .extension()
                .is_some_and(|extension| extension == HOLDS_ONLY_TESTS)
            || named.is_some_and(|named| named.set.is_match(path)))
}
