use std::path::{Path, PathBuf};

use anyhow::bail;

use crate::endless_wait_lint::is_only_for_tests;
use crate::files;
use crate::program_lint::is_crate_or_example;
use crate::test_items::{Word, regions, words};

pub const MESSAGE: &str = "code that starts or reads a job picks its job runner itself, so it would go around the one this machine has: take it from jobs::job_runner(), which reads the machine file, or, in a server that outlives a change of that file, from jobs::job_runner_picked_at_each_use(). Only the commands that handle the keeper's service or timers (up, down, keep, at, restore, restart, merge-here and remove) call up::systemd(), and status reads that service through up::KeepersService. Only crates/os and up, whose persistent services are systemd's alone, construct Systemd or Supervised, only crates/jobs/src/runner.rs calls os::runner_of_kind, and only a test calls os::stand_in_for_the_job_runner";

const MAY_CONSTRUCT: &[&str] = &["crates/jobs/src/runner.rs", "crates/os", "crates/wf/src/up"];
const HANDLE_SERVICES: &[&str] = &[
    "crates/wf/src/factory/at.rs",
    "crates/wf/src/factory/keeper.rs",
    "crates/wf/src/factory/merging.rs",
    "crates/wf/src/factory/restart.rs",
    "crates/wf/src/factory/restore.rs",
    "crates/wf/src/factory/run_changes.rs",
    "crates/wf/src/factory/up.rs",
    "crates/wf/src/removal/state.rs",
];
const UPS_SYSTEMD: &str = "systemd";
const MODULE_OF_TESTS: &str = "_tests";
const RUNNERS: [&str; 2] = ["Systemd", "Supervised"];
const PICKS: [&str; 2] = ["stand_in_for_the_job_runner", "runner_of_kind"];

#[derive(Debug, PartialEq, Eq)]
pub struct PickedAt {
    pub path: PathBuf,
    pub line: usize,
}

fn picks_a_runner(words: &[Word<'_>]) -> bool {
    let next = |after: usize| words.get(after).map(|word| word.text);
    match next(0) {
        Some(function) if PICKS.contains(&function) => true,
        Some(runner) if RUNNERS.contains(&runner) => {
            matches!((next(1), next(2)), (Some(":"), Some(":")) | (Some("as"), _))
        }
        _ => false,
    }
}

fn asks_up_for_systemd(words: &[Word<'_>], at: usize) -> bool {
    let is = |at: Option<usize>, text: &str| {
        at.and_then(|at| words.get(at))
            .is_some_and(|word| word.text == text)
    };
    let from_up =
        is(at.checked_sub(1), ":") && is(at.checked_sub(2), ":") && is(at.checked_sub(3), "up");
    let called_or_renamed = is(at.checked_add(1), "(") || is(at.checked_add(1), "as");
    is(Some(at), UPS_SYSTEMD) && (from_up || called_or_renamed) && !is(at.checked_sub(1), "fn")
}

fn is_a_module_of_tests(relative: &Path) -> bool {
    relative
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.ends_with(MODULE_OF_TESTS))
}

pub fn runners_picked(source: &str, handles_services: bool) -> Vec<usize> {
    let words = words(source);
    let tests = regions(source).tests;
    (0..words.len())
        .filter(|at| {
            picks_a_runner(&words[*at..]) || !handles_services && asks_up_for_systemd(&words, *at)
        })
        .filter(|at| !tests.iter().any(|region| words[*at].starts_in(region)))
        .map(|at| words[at].line_in(source))
        .collect()
}

pub fn scan(root: &Path, sources: &[PathBuf]) -> anyhow::Result<Vec<PickedAt>> {
    let mut found = Vec::new();
    for path in sources {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let may_construct = MAY_CONSTRUCT.iter().any(|own| relative.starts_with(own));
        let is_for_tests = is_only_for_tests(relative) || is_a_module_of_tests(relative);
        if !is_crate_or_example(relative) || may_construct || is_for_tests {
            continue;
        }
        let handles_services = HANDLE_SERVICES.iter().any(|own| relative == Path::new(own));
        let lines = runners_picked(&std::fs::read_to_string(path)?, handles_services);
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
fn asks() { jobs::job_runner(); let said = \"Systemd::new()\"; }
fn supervises() { os::Supervised::new(); }
fn picks() { os::runner_of_kind(kind, limits); }
#[cfg(test)]
mod tests { fn own() { os::Systemd::new(); } }
";
        assert_eq!(runners_picked(source, false), [1, 3, 4, 5, 7, 8]);
    }

    #[test]
    fn ups_systemd_is_found_where_it_is_called_or_imported_unless_the_file_handles_services() {
        let source = "use crate::up::systemd;
use crate::up::{keep, systemd as runner};
fn hidden() { crate::up::systemd().with_read_limits(limits); }
fn imported() { systemd(); }
fn systemd() {}
fn other() { let systemd = jobs::job_runner(); let said = \"up::systemd()\"; }
#[cfg(test)]
mod tests { fn own() { crate::up::systemd(); } }
";
        assert_eq!(runners_picked(source, false), [1, 2, 3, 4]);
        assert!(runners_picked(source, true).is_empty());
        assert_eq!(
            runners_picked("fn own() { os::Systemd::new(); }", true),
            [1]
        );
    }

    #[test]
    fn only_a_command_that_handles_the_keepers_service_or_timers_calls_ups_systemd() {
        let root = tempfile::tempdir().unwrap();
        files::tests::git(root.path(), &["init", "-q"]).unwrap();
        for name in [
            "at",
            "dispatch",
            "keeper",
            "restore",
            "run_changes",
            "status",
            "up",
            "way_back_tests",
        ] {
            let path = root.path().join(format!("crates/wf/src/factory/{name}.rs"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "fn a() { crate::up::systemd(); }\n").unwrap();
        }
        assert_eq!(
            check(root.path()).unwrap_err().to_string(),
            format!(
                "crates/wf/src/factory/dispatch.rs:1, crates/wf/src/factory/status.rs:1: {MESSAGE}"
            )
        );
    }

    #[test]
    fn the_error_names_each_place_and_the_function_to_call_and_lets_os_up_and_tests_construct() {
        let root = tempfile::tempdir().unwrap();
        files::tests::git(root.path(), &["init", "-q"]).unwrap();
        for relative in [
            "crates/jobs/src/runner.rs",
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
        assert!(MESSAGE.contains("jobs::job_runner()"));
    }
}
