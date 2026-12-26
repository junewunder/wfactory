mod annotated;
mod go;
mod python;
mod script;
mod words;

use std::path::Path;

use crate::tests_seen::ReadTest;

pub const SCRIPTS: [&str; 8] = ["js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts"];
const TEST_FOLDERS: [&str; 7] = [
    "test",
    "tests",
    "__tests__",
    "spec",
    "specs",
    "e2e",
    "cypress",
];
const BEGINS_A_TEST_FILE: [&str; 2] = ["test_", "test-"];
const ENDS_A_TEST_FILE: [&str; 9] = [
    "_test", "-test", ".test", "_spec", "-spec", ".spec", "_tests", "Test", "Tests",
];
const HOLDS_CODE: [&str; 18] = [
    "bats", "c", "cc", "clj", "cpp", "cs", "dart", "erl", "ex", "exs", "hs", "lua", "m", "php",
    "rb", "scala", "sh", "swift",
];
const HOLDS_ONLY_TESTS: &str = "bats";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Python,
    Script,
    Go,
    Annotated,
}

impl Language {
    pub fn of(path: &Path) -> Option<Language> {
        let extension = path.extension()?.to_str()?;
        let is_a_test_file = || {
            is_named_like_a_test_file(path)
                || path.file_stem().is_some_and(|stem| stem == "tests")
                || path.parent().is_some_and(|parent| {
                    parent
                        .iter()
                        .any(|part| TEST_FOLDERS.iter().any(|folder| part == *folder))
                })
        };
        match extension {
            "py" if is_a_test_file() => Some(Language::Python),
            "go" if is_named_like_a_test_file(path) => Some(Language::Go),
            "java" | "kt" => Some(Language::Annotated),
            _ if SCRIPTS.contains(&extension) && is_a_test_file() => Some(Language::Script),
            _ => None,
        }
    }

    pub fn tests_in(self, source: &str) -> Vec<ReadTest> {
        match self {
            Language::Python => python::tests_in(source),
            Language::Script => script::tests_in(source),
            Language::Go => go::tests_in(source),
            Language::Annotated => annotated::tests_in(source),
        }
    }
}

pub fn is_named_as_a_test_file(path: &Path) -> bool {
    let extension = path.extension().and_then(|extension| extension.to_str());
    extension.is_some_and(|extension| {
        extension == HOLDS_ONLY_TESTS
            || HOLDS_CODE.contains(&extension) && is_named_like_a_test_file(path)
    })
}

pub fn is_named_like_a_test_file(path: &Path) -> bool {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| {
            BEGINS_A_TEST_FILE
                .iter()
                .any(|begins| stem.starts_with(begins))
                || ENDS_A_TEST_FILE.iter().any(|ends| stem.ends_with(ends))
        })
}
