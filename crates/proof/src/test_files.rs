use std::path::{Path, PathBuf};

use anyhow::Context;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::git;
use crate::new_tests::is_rust;
use crate::other_tests::is_named_like_a_test_file;
use crate::readers::TOOLS;

const HOLD_NO_CODE: [&str; 53] = [
    "adoc",
    "avif",
    "bmp",
    "cfg",
    "conf",
    "css",
    "csv",
    "diff",
    "gif",
    "ico",
    "ini",
    "jpeg",
    "jpg",
    "json",
    "json5",
    "jsonc",
    "jsonl",
    "lock",
    "lockb",
    "log",
    "map",
    "markdown",
    "md",
    "mmd",
    "mod",
    "mp3",
    "mp4",
    "ndjson",
    "otf",
    "parquet",
    "patch",
    "pdf",
    "png",
    "po",
    "pot",
    "properties",
    "rst",
    "snap",
    "sum",
    "svg",
    "tiff",
    "toml",
    "tsv",
    "ttf",
    "txt",
    "typed",
    "wav",
    "webm",
    "webp",
    "woff",
    "woff2",
    "yaml",
    "yml",
];
const BEGINS_A_SCRIPT: &[u8] = b"#!";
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
    tool: usize,
}

impl ChangedTests {
    pub fn may_add_tests(&self) -> bool {
        self.after.is_some() && self.before != self.after
    }

    pub fn is_edited(&self) -> bool {
        self.before.is_some() && self.may_add_tests()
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
        path: path.clone(),
        before,
        after,
        tool: at,
    }))
}

pub fn has_no_reader(top: &Path, change: &git::Change) -> anyhow::Result<bool> {
    let path = &change.path;
    let Some(extension) = path.extension() else {
        let content = change.candidate.content(top)?;
        return Ok(content.is_some_and(|content| content.starts_with(BEGINS_A_SCRIPT)));
    };
    let has_a_reader = is_rust(path) || TOOLS.iter().any(|tool| tool.reads(path));
    let holds_no_code = HOLD_NO_CODE
        .iter()
        .any(|one| extension.eq_ignore_ascii_case(one));
    Ok(!has_a_reader && !holds_no_code)
}

pub fn is_a_test_file_in_any_language(path: &Path, named: Option<&TestFiles>) -> bool {
    is_named_like_a_test_file(path)
        || path
            .extension()
            .is_some_and(|extension| extension == HOLDS_ONLY_TESTS)
        || named.is_some_and(|named| named.set.is_match(path))
}
