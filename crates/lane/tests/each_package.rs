#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use jiff::SignedDuration;
use lane::{
    AllNeededAsk, Clock, EachPackage, NeededChecks, OnTheseFiles, OwnerCheck, OwnerCheckRun,
    OwnerScope, Repo, RunAsk, RunCheck,
};
use support::owner_session::{OwnerSession, RUNNING};
use support::{Harness, exited, git, run_check};

const WORKSPACE: &str = "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n";
const ON_A: &str = "[dependencies]\na = { path = \"../a\" }\n";
const IN_A: &str = "crates/a/src/lib.rs";
const TESTS: &str = "tests";

fn writes(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn writes_package(root: &Path, name: &str, more: &str) {
    let manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{more}");
    writes(root, &format!("crates/{name}/Cargo.toml"), &manifest);
    writes(root, &format!("crates/{name}/src/lib.rs"), "");
}

fn b_on_a_and_c() -> Harness {
    let harness = Harness::new();
    let root = &harness.root;
    writes(root, "Cargo.toml", WORKSPACE);
    writes(root, "Cargo.lock", "version = 4\n");
    writes_package(root, "a", "");
    writes_package(root, "b", ON_A);
    writes_package(root, "c", "");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "a workspace"]);
    git(root, &["push", "-q", "origin", "main"]);
    git(root, &["checkout", "-q", "-b", "work"]);
    harness
}

fn tests_with(command: &[&str]) -> RunCheck {
    RunCheck {
        command: command.iter().map(|word| (*word).to_owned()).collect(),
        ..run_check(TESTS, TESTS)
    }
}

fn tests() -> OwnerCheck {
    OwnerCheck::from(tests_with(&["tests-of", "{package}"]))
        .for_each_package(EachPackage::of_cargo())
        .unwrap()
}

fn session(harness: &Harness, checks: Vec<OwnerCheck>) -> OwnerSession<'_> {
    let mut session = OwnerSession::of(harness);
    session.scope = session.scope.with_checks(checks);
    session
}

fn needed(harness: &Harness, checks: Vec<OwnerCheck>) -> NeededChecks {
    let session = session(harness, checks);
    session
        .scope
        .needed_checks(
            &mut harness.store(),
            &*harness.os,
            harness.clock.now(),
            &Repo::new(&harness.root),
            &session.checks,
        )
        .unwrap()
}

fn names(needed: &NeededChecks) -> Vec<&str> {
    needed.checks.iter().map(|one| one.check.as_str()).collect()
}

#[test]
fn a_change_in_one_package_calls_for_the_check_on_it_and_on_those_that_depend_on_it() {
    let harness = b_on_a_and_c();
    writes(&harness.root, IN_A, "pub fn new() {}\n");
    let of_a = needed(&harness, vec![tests()]);
    assert_eq!(names(&of_a), ["tests:a", "tests:b"]);
    assert_eq!(of_a.checks[1].called_for_by, [IN_A]);
    assert_eq!(of_a.checks[1].package.as_deref(), Some("b"));
    assert!(of_a.packages_unread.is_empty() && of_a.covered_by_no_check.is_empty());
    let words = of_a.in_words();
    assert!(
        words.contains("- tests:b, called for by crates/a/src/lib.rs: never ran"),
        "{words}"
    );
}

#[test]
fn the_repositorys_own_cargo_settings_are_read_so_that_a_named_registry_is_known() {
    let company = "[registries.company]\nindex = \"sparse+https://registry.invalid/\"\n";
    let included = "include = [\"../settings/company.toml\"]\n";
    let (settings, older) = (".cargo/config.toml", ".cargo/config");
    for (files, link) in [
        (vec![(settings, company)], None),
        (vec![(older, company)], None),
        (vec![(settings, company)], Some(("config.toml", older))),
        (
            vec![("settings/company.toml", company), (settings, included)],
            None,
        ),
    ] {
        let harness = b_on_a_and_c();
        let root = &harness.root;
        for (file, text) in &files {
            writes(root, file, text);
        }
        if let Some((target, at)) = link {
            std::os::unix::fs::symlink(target, root.join(at)).unwrap();
        }
        let from_company = "[dependencies]\nserde = { version = \"1\", registry = \"company\" }\n";
        writes_package(root, "c", from_company);
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", "a registry"]);
        git(root, &["push", "-q", "origin", "HEAD:main"]);
        writes(root, IN_A, "pub fn new() {}\n");
        let of_a = needed(&harness, vec![tests()]);
        assert_eq!(of_a.packages_unread, [], "{files:?} {link:?}");
        assert_eq!(names(&of_a), ["tests:a", "tests:b"], "{files:?} {link:?}");
    }
}

#[test]
fn the_lockfile_calls_for_every_package_unless_the_factory_names_other_files() {
    let harness = b_on_a_and_c();
    writes(&harness.root, "Cargo.lock", "version = 4\n# moved\n");
    assert_eq!(
        names(&needed(&harness, vec![tests()])),
        ["tests:a", "tests:b", "tests:c"]
    );
    let each = EachPackage::of_cargo().reached_from_outside_by(["Cargo.toml"]);
    let narrower = OwnerCheck::from(tests_with(&["tests-in", "{directory}"]))
        .for_each_package(each)
        .unwrap();
    let none = needed(&harness, vec![narrower.clone()]);
    assert_eq!(names(&none), [""; 0]);
    assert_eq!(none.covered_by_no_check, ["Cargo.lock"]);
    writes(&harness.root, "crates/c/src/lib.rs", "pub fn new() {}\n");
    assert_eq!(names(&needed(&harness, vec![narrower])), ["tests:crates/c"]);
}

#[test]
fn those_that_depended_on_a_deleted_package_are_called_for_and_it_is_not() {
    let harness = b_on_a_and_c();
    std::fs::remove_dir_all(harness.root.join("crates/a")).unwrap();
    writes_package(&harness.root, "b", "");
    let read = needed(&harness, vec![tests()]);
    assert_eq!(names(&read), ["tests:b"]);
    assert!(read.checks[0].called_for_by.contains(&String::from(IN_A)));
    assert!(read.packages_unread.is_empty());
}

#[test]
fn a_workspace_that_cannot_be_read_calls_for_every_package_and_says_why() {
    let harness = b_on_a_and_c();
    writes(&harness.root, "crates/c/Cargo.toml", "[package\n");
    let unread = needed(&harness, vec![tests()]);
    assert_eq!(names(&unread), ["tests:a", "tests:b", "tests:crates/c"]);
    assert_eq!(unread.packages_unread[0].check, TESTS);
    let words = unread.in_words();
    assert!(
        words.contains("The packages tests runs for could not be told apart")
            && words.contains("crates/c/Cargo.toml"),
        "{words}"
    );
}

#[test]
fn what_is_staged_calls_for_the_packages_it_reaches_whatever_else_changed() {
    let harness = b_on_a_and_c();
    writes(&harness.root, "crates/b/src/lib.rs", "pub fn new() {}\n");
    git(&harness.root, &["add", "-A"]);
    writes(&harness.root, IN_A, "pub fn new() {}\n");
    let scope = OwnerScope::new(harness.root.clone(), Vec::new(), None).with_checks([tests()]);
    let staged = scope.files_staged_in_gits_index().unwrap();
    let left = staged.needed_checks(&mut harness.store()).unwrap();
    let left: Vec<&str> = left.iter().map(|one| one.check.as_str()).collect();
    assert_eq!(left, ["tests:b"]);
}

#[test]
fn each_package_runs_as_a_job_of_its_own_whose_verdict_is_its_alone() {
    let harness = b_on_a_and_c();
    writes(&harness.root, IN_A, "pub fn new() {}\n");
    for command in ["tests-of a", "tests-of b"] {
        harness.check_ends(command, vec![RUNNING, RUNNING, exited(0)]);
    }
    let mut session = session(&harness, vec![tests()]);
    let mut asks = |check: &str, wait: SignedDuration| {
        let ask = RunAsk {
            check: check.to_owned(),
            wait,
            restart: false,
        };
        session.with_runner(|scope, runner, checks, unanswered| {
            scope.run_check(runner, &ask, checks, unanswered)
        })
    };
    let started = asks("tests:b", SignedDuration::ZERO).unwrap();
    assert!(
        matches!(&started, OwnerCheckRun::Running { check, .. } if check == "tests:b"),
        "{started:?}"
    );
    let ended = asks("tests:b", SignedDuration::from_mins(5)).unwrap();
    assert_eq!((ended.verdict(), ended.job()), ("pass", started.job()));
    for (check, why) in [
        ("tests:gone", "name one of tests:a, tests:b, tests:c"),
        (TESTS, "run_check's check is one of: tests:{package}"),
    ] {
        let refused = asks(check, SignedDuration::ZERO).unwrap_err().to_string();
        assert!(refused.contains(why), "{refused}");
    }

    let repo = Repo::new(&harness.root);
    let all = AllNeededAsk {
        wait: SignedDuration::from_mins(5),
        go_on: false,
    };
    let run = session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_all_needed(runner, &repo, all, checks, unanswered)
            .unwrap()
    });
    assert!(run.all_passed(), "{run:?}");
    assert!(
        run.needed
            .checks
            .iter()
            .all(|one| matches!(one.on_these_files, OnTheseFiles::Passed(_)))
    );
    let commands: Vec<Vec<String>> = harness
        .os
        .starts()
        .into_iter()
        .map(|spec| spec.command.clone())
        .collect();
    assert_eq!(commands, [["tests-of", "b"], ["tests-of", "a"]]);
}

#[test]
fn a_command_with_no_place_for_a_package_is_refused_with_the_places_it_can_have() {
    let refused = OwnerCheck::from(tests_with(&["cargo", "test"]))
        .for_each_package(EachPackage::of_javascript())
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("{package}") && refused.contains("{directory}"),
        "{refused}"
    );
}
