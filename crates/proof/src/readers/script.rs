use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::reported::{Checkout, Report, Tool};
use crate::other_tests::{Language, SCRIPTS};
use crate::result_lines::Result as Line;
use crate::tests_seen::{INSIDE_A_GROUP, ReadTest};

const HOLDS_ONLY_TESTS: &str = "__tests__";
const NAMES_A_TEST_FILE: [&str; 2] = ["test", "spec"];
const BELONG_TO_TESTS: [&str; 3] = [HOLDS_ONLY_TESTS, "__snapshots__", "__mocks__"];
const FAILED: &str = "failed";

pub struct VitestOrJest;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    test_results: Vec<FileRan>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileRan {
    name: PathBuf,
    #[serde(default)]
    status: String,
    #[serde(default)]
    assertion_results: Vec<TestRan>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TestRan {
    #[serde(default)]
    ancestor_titles: Vec<String>,
    title: String,
    status: String,
}

impl Tool for VitestOrJest {
    fn reads(&self, path: &Path) -> bool {
        path.extension()
            .is_some_and(|extension| SCRIPTS.iter().any(|script| extension == *script))
    }

    fn finds_by_default(&self, path: &Path) -> bool {
        let is_named_as_one = path
            .file_stem()
            .and_then(|stem| Path::new(stem).extension().or(Some(stem)))
            .is_some_and(|last| NAMES_A_TEST_FILE.iter().any(|name| last == *name));
        is_named_as_one || is_below(path, &[HOLDS_ONLY_TESTS])
    }

    fn keeps_beside_tests(&self, path: &Path) -> bool {
        is_below(path, &BELONG_TO_TESTS)
    }

    fn tests_in(&self, source: &str) -> Vec<ReadTest> {
        Language::Script.tests_in(source)
    }

    fn name_in_the_source<'n>(&self, reported: &'n str) -> &'n str {
        reported
    }

    fn report(&self, output: &str, checkout: &Checkout) -> Report {
        let mut report = Report::default();
        for document in documents_in(output) {
            report.is_there = true;
            for ran in document.test_results {
                let Some(file) = checkout.path_of(&ran.name) else {
                    continue;
                };
                if ran.assertion_results.is_empty() && ran.status == FAILED {
                    report.not_loaded.insert(file);
                    continue;
                }
                for test in ran.assertion_results {
                    report.saw(file.clone(), test.full_name(), test.result());
                }
            }
        }
        report
    }
}

impl TestRan {
    fn full_name(&self) -> String {
        self.ancestor_titles
            .iter()
            .chain([&self.title])
            .map(String::as_str)
            .filter(|title| !title.is_empty())
            .collect::<Vec<_>>()
            .join(INSIDE_A_GROUP)
    }

    fn result(&self) -> Line {
        match self.status.as_str() {
            "passed" => Line::Ok,
            FAILED => Line::Failed,
            "pending" | "skipped" | "todo" | "disabled" => Line::Ignored,
            _ => Line::Unread,
        }
    }
}

impl Checkout {
    fn path_of(&self, reported: &Path) -> Option<PathBuf> {
        if reported.is_absolute() {
            return reported.strip_prefix(&self.top).ok().map(Path::to_owned);
        }
        let reported = reported.strip_prefix(".").unwrap_or(reported);
        Some(self.dir.join(reported))
    }
}

fn is_below(path: &Path, folders: &[&str]) -> bool {
    path.parent().is_some_and(|parent| {
        parent
            .iter()
            .any(|part| folders.iter().any(|folder| part == *folder))
    })
}

fn documents_in(output: &str) -> Vec<Document> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < output.len() {
        let rest = &output[at..];
        let line = rest.find('\n').map_or(rest.len(), |end| end + 1);
        let mut read = 0;
        if rest.trim_start().starts_with('{') {
            let mut documents = serde_json::Deserializer::from_str(rest).into_iter::<Document>();
            if let Some(Ok(document)) = documents.next() {
                read = documents.byte_offset();
                found.push(document);
            }
        }
        at += if read == 0 { line } else { read };
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_patterns_of_both_tools_find_a_file() {
        for (path, is_found) in [
            ("src/cart.test.ts", true),
            ("src/cart.spec.mjs", true),
            ("cart.a.test.tsx", true),
            ("web/__tests__/deep/cart.js", true),
            ("test.js", true),
            ("tests/cart.ts", false),
            ("src/cart.tests.ts", false),
            ("src/latest.ts", false),
        ] {
            assert_eq!(
                VitestOrJest.finds_by_default(Path::new(path)),
                is_found,
                "{path}"
            );
        }
    }

    #[test]
    fn a_report_is_read_among_other_lines_on_one_line_or_many_and_a_cut_one_is_not() {
        let whole = r#"{"testResults":[{"name":"/a.test.ts","assertionResults":[]}]}"#;
        let spread = whole
            .replace(":[", ":\n[\n")
            .replace("{\"name", "{\n\"name");
        for (output, documents) in [
            (format!("> a@1 test\n{{\"other\": 1}}\n{whole}\ndone\n"), 1),
            (format!("{spread}\n{whole}"), 2),
            (whole[..whole.len() - 2].to_owned(), 0),
            (String::from("{ é\n"), 0),
        ] {
            assert_eq!(documents_in(&output).len(), documents, "{output}");
        }
    }
}
