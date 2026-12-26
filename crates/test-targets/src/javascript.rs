use std::path::Path;

use wf::JobTarget;

use crate::checkout::{Checkout, as_a_pattern, asked};

const EXTENSIONS: [&str; 8] = ["js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts"];
const FOLDERS: [&str; 3] = ["__tests__", "test", "tests"];
const WORDS: [&str; 5] = ["test", "tests", "spec", "specs", "e2e"];
const BETWEEN_NAMES_AS_SHOWN: [&str; 2] = [" > ", " › "];
const BETWEEN_NAMES_AS_MATCHED: &str = "(?: [>›])? ";
const ONE_TEST: &str = "--testNamePattern";

pub fn vitest(job: &str) -> JobTarget {
    JobTarget {
        job: job.to_owned(),
        description: format!(
            "{}. Vitest also runs every other test file whose path contains the one named",
            takes("Vitest")
        ),
        args: |root, target| args(root, target, &[]),
    }
}

pub fn jest(job: &str) -> JobTarget {
    JobTarget {
        job: job.to_owned(),
        description: takes("Jest"),
        args: |root, target| args(root, target, &["--runTestsByPath"]),
    }
}

fn takes(runner: &str) -> String {
    format!(
        "one {runner} file by its path from the top of the checkout, as src/NAME.test.ts, or one test in it by its whole name, as src/NAME.test.ts::adds two numbers, with the names of the describe blocks around it before it if wanted, as src/NAME.test.ts::sums > adds two numbers. A name that matches no test skips them all and still passes, so check in the output that the test ran"
    )
}

fn args(root: &Path, target: &str, before: &[&str]) -> Result<Vec<String>, String> {
    let asked = asked(target)?;
    let file = Checkout::at(root)?.test_file(asked.path, is_a_test_file)?;
    let one_test = asked
        .test
        .map(|test| [ONE_TEST.to_owned(), pattern(test)])
        .into_iter()
        .flatten();
    Ok(before
        .iter()
        .map(|flag| (*flag).to_owned())
        .chain([file])
        .chain(one_test)
        .collect())
}

fn pattern(test: &str) -> String {
    let matched = BETWEEN_NAMES_AS_SHOWN
        .iter()
        .fold(as_a_pattern(test), |pattern, shown| {
            pattern.replace(shown, BETWEEN_NAMES_AS_MATCHED)
        });
    format!("(?:^| ){matched}$")
}

fn is_a_test_file(file: &Path) -> bool {
    let is_a_script = file
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| EXTENSIONS.contains(&extension));
    let says_so = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| {
            stem.split(['.', '-', '_'])
                .any(|word| WORDS.contains(&word))
        });
    let lies_among_tests = file.parent().is_some_and(|folder| {
        folder
            .iter()
            .any(|name| FOLDERS.iter().any(|tests| name == *tests))
    });
    is_a_script && (says_so || lies_among_tests)
}
