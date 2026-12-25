use std::path::{Path, PathBuf};

use anyhow::bail;

use crate::endless_wait_lint::is_only_for_tests;
use crate::files;
use crate::program_lint::is_crate_or_example;
use crate::test_items::{Word, regions, words};

pub const MESSAGE: &str = "code that starts or reads a job picks its job runner itself, so it would go around the one this machine has: take it from os::job_runner(). Only crates/os and up, whose persistent services are systemd's alone, construct Systemd, and only a test calls os::stand_in_for_the_job_runner";

const MAY_CONSTRUCT: [&str; 2] = ["crates/os", "crates/wf/src/up"];
const SYSTEMD: &str = "Systemd";
const STAND_IN: &str = "stand_in_for_the_job_runner";

#[derive(Debug, PartialEq, Eq)]
pub struct PickedAt {
    pub path: PathBuf,
    pub line: usize,
}

fn picks_a_runner(words: &[Word<'_>]) -> bool {
    let next = |after: usize| words.get(after).map(|word| word.text);
    match next(0) {
        Some(STAND_IN) => true,
        Some(SYSTEMD) => {
            matches!((next(1), next(2)), (Some(":"), Some(":")) | (Some("as"), _))
        }
        _ => false,
    }
}

pub fn runners_picked(source: &str) -> Vec<usize> {
    let words = words(source);
    let tests = regions(source).tests;
    (0..words.len())
        .filter(|at| picks_a_runner(&words[*at..]))
        .filter(|at| !tests.iter().any(|region| words[*at].starts_in(region)))
        .map(|at| words[at].line_in(source))
        .collect()
}

pub fn scan(root: &Path, sources: &[PathBuf]) -> anyhow::Result<Vec<PickedAt>> {
    let mut found = Vec::new();
    for path in sources {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let may_construct = MAY_CONSTRUCT.iter().any(|own| relative.starts_with(own));
        if !is_crate_or_example(relative) || may_construct || is_only_for_tests(relative) {
            continue;
        }
        let lines = runners_picked(&std::fs::read_to_string(path)?);
        found.extend(lines.into_iter().map(|line| PickedAt {
            path: relative.to_path_buf(),
            line,
        }));
    }
    Ok(found)
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let found = scan(root, &files::with_extension(root, "rs")?)?;
    if found.is_empty() {
        return Ok(());
    }
    let places: Vec<String> = found
        .iter()
        .map(|picked| format!("{}:{}", picked.path.display(), picked.line))
        .collect();
    bail!("{}: {MESSAGE}", places.join(", "))
}

#[cfg(test)]
mod tests {
    use super::{MESSAGE, check, runners_picked};
    use crate::files;

    #[test]
    fn a_systemd_constructed_or_renamed_and_a_stand_in_are_found_outside_a_files_tests() {
        let source = "use os::Systemd as Runner;
fn takes(os: &os::Systemd) -> Systemd {}
fn own() { let os = os::Systemd::new(); }
fn other() { Systemd::default(); }
fn stands_in() { os::stand_in_for_the_job_runner(mine); }
fn asks() { os::job_runner(); let said = \"Systemd::new()\"; }
#[cfg(test)]
mod tests { fn own() { os::Systemd::new(); } }
";
        assert_eq!(runners_picked(source), [1, 3, 4, 5]);
    }

    #[test]
    fn the_error_names_each_place_and_the_function_to_call_and_lets_os_up_and_tests_construct() {
        let root = tempfile::tempdir().unwrap();
        files::tests::git(root.path(), &["init", "-q"]).unwrap();
        for relative in [
            "crates/os/src/runner.rs",
            "crates/wf/src/up/keeper.rs",
            "crates/wf/tests/jobs.rs",
            "crates/test-services/src/lib.rs",
            "crates/wf/src/job.rs",
            "examples/toy/src/main.rs",
        ] {
            let path = root.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "\nfn a() { os::Systemd::new(); }\n").unwrap();
        }
        assert_eq!(
            check(root.path()).unwrap_err().to_string(),
            format!("crates/wf/src/job.rs:2, examples/toy/src/main.rs:2: {MESSAGE}")
        );
        assert!(MESSAGE.contains("os::job_runner()"));
    }
}
