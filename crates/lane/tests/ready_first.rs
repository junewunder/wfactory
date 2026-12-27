#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use jiff::SignedDuration;
use lane::{
    AllNeededAsk, AllNeededRun, CheckAnswer, CheckTarget, EachPackage, Judged, OperatorCheck,
    OwnerCheckRun, READY_LIMIT_AT_MOST, Readiness, Remedy, Repo, RunAsk, WhatToDo,
};
use support::owner_session::{GATE, NOTES, OwnerSession, passed};
use support::{Harness, exited, git, run_check};

const INSTALLED: &str = "installed";
const INSTALL: &str = "install";
const SAYS_SO: &str = "test -e installed || { echo looking >&2; printf 'not \\033[31minstalled\\033[0m\\n\\n'; exit 3; }";

fn shell(script: &str, remedy: Remedy) -> Readiness {
    Readiness::told_by(["sh", "-c", script], remedy)
}

fn gate(readiness: Readiness) -> OperatorCheck {
    OperatorCheck::from(run_check(GATE, GATE))
        .only_when_ready(readiness)
        .unwrap()
}

fn harness() -> Harness {
    let harness = Harness::new();
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
    std::fs::write(harness.root.join(".git/info/exclude"), "installed\n").unwrap();
    std::fs::write(harness.root.join(NOTES), "one\n").unwrap();
    harness.check_ends(GATE, vec![exited(0)]);
    harness
}

fn session(harness: &Harness, checks: impl IntoIterator<Item = OperatorCheck>) -> OwnerSession<'_> {
    let mut session = OwnerSession::of(harness);
    session.scope = session.scope.with_checks(checks);
    session.scope.may_start[0].name = String::from(INSTALL);
    session
}

fn needs_the_job() -> OperatorCheck {
    gate(shell(SAYS_SO, Remedy::job(INSTALL)))
}

fn install(at: &Path) {
    std::fs::write(at.join(INSTALLED), "").unwrap();
}

fn all_needed(session: &mut OwnerSession<'_>, go_on: bool) -> AllNeededRun {
    let repo = Repo::new(&session.harness.root);
    let ask = AllNeededAsk {
        wait: SignedDuration::from_mins(5),
        go_on,
    };
    session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_all_needed(runner, &repo, ask, checks, unanswered)
            .unwrap()
    })
}

#[test]
fn a_check_that_is_not_ready_starts_nothing_and_runs_on_the_same_files_after_the_remedy() {
    let harness = harness();
    let mut session = session(&harness, [needs_the_job()]);
    let run = session.runs();
    assert_eq!((run.verdict(), run.job()), ("no_verdict", None));
    let words = run.in_words();
    assert!(
        words.contains("failed (exit 3), and its last line is: not installed.")
            && words.contains("start the job install with start_job"),
        "{words}"
    );
    assert_eq!(
        CheckAnswer::in_words(&words),
        Some(CheckAnswer::NotStarted),
        "{words}"
    );
    assert_eq!(session.started(), 0);
    assert_eq!(session.runs().verdict(), "no_verdict");

    install(&harness.root);
    passed(&session.runs());
    assert_eq!(session.started(), 1);
}

#[test]
fn a_check_runs_once_what_is_installed_is_what_the_lock_file_says_whenever_each_was_written() {
    let harness = harness();
    let lock = harness.root.join("a.lock");
    std::fs::write(harness.root.join(".git/info/exclude"), "b\n").unwrap();
    std::fs::write(&lock, "one\n").unwrap();
    let readiness = Readiness::installed_as_locked("a.lock", "b/a.lock", Remedy::job(INSTALL));
    let mut session = session(&harness, [gate(readiness)]);
    let words = session.runs().in_words();
    assert!(
        words.contains("there is no b/a.lock, which installing from a.lock writes")
            && words.contains("start the job install with start_job"),
        "{words}"
    );
    std::fs::create_dir(harness.root.join("b")).unwrap();
    let install = || std::fs::copy(&lock, harness.root.join("b/a.lock")).unwrap();
    install();
    let written = std::fs::File::options().write(true).open(&lock).unwrap();
    let at = written.metadata().unwrap().modified().unwrap();
    written
        .set_modified(at + std::time::Duration::from_secs(3600))
        .unwrap();
    passed(&session.runs());

    std::fs::write(&lock, "two\n").unwrap();
    let run = session.runs();
    assert_eq!((run.verdict(), run.job()), ("no_verdict", None));
    let words = run.in_words();
    assert!(words.contains("going by b/a.lock"), "{words}");
    install();
    passed(&session.runs());
    assert_eq!(session.started(), 2);
}

#[test]
fn a_check_that_is_ready_and_fails_is_a_failure() {
    let harness = harness();
    harness.check_ends(GATE, vec![exited(1)]);
    install(&harness.root);
    let mut session = session(&harness, [needs_the_job()]);
    let OwnerCheckRun::Ended(finished) = session.runs() else {
        panic!("it did not run");
    };
    assert!(matches!(
        finished.judged,
        Judged::Fail { exit: Some(1), .. }
    ));
}

#[test]
fn a_quick_command_that_hangs_is_cut_off_with_all_it_started_and_the_check_runs() {
    let harness = harness();
    let hangs = "(sleep 1; touch outlived) & sleep 600";
    let readiness =
        shell(hangs, Remedy::words("Install.")).within(SignedDuration::from_millis(200));
    let mut session = session(&harness, [gate(readiness)]);
    let began = os::call_began();
    passed(&session.runs());
    assert!(began.elapsed().as_secs() < 60);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(!harness.root.join("outlived").exists());
}

#[test]
fn a_quick_command_that_cannot_be_started_says_the_check_is_not_ready() {
    let harness = harness();
    let missing = Readiness::told_by(
        ["./node_modules/ready"],
        Remedy::words("Run  the\ninstall."),
    );
    let mut session = session(&harness, [gate(missing)]);
    let words = session.runs().in_words();
    assert!(
        words.contains("cannot run ./node_modules/ready")
            && words.contains("What to do: Run the install. Then ask"),
        "{words}"
    );
    assert_eq!(session.started(), 0);
}

#[test]
fn a_pass_on_these_files_answers_with_no_need_for_the_quick_command() {
    let harness = harness();
    install(&harness.root);
    let mut session = session(&harness, [needs_the_job()]);
    passed(&session.runs());
    std::fs::remove_file(harness.root.join(INSTALLED)).unwrap();
    assert_eq!(session.runs().verdict(), "already_passed");
    assert_eq!(session.restarts().verdict(), "no_verdict");
    assert_eq!(session.started(), 1);
}

#[test]
fn a_target_of_a_check_that_is_not_ready_is_not_started_either() {
    let harness = harness();
    let check = needs_the_job().on_a_target(CheckTarget {
        description: String::from("any"),
        args: |_, target| Ok(vec![target.to_owned()]),
    });
    let mut session = session(&harness, [check]);
    let ask = RunAsk {
        check: String::from(GATE),
        wait: SignedDuration::ZERO,
        restart: lane::Restart::WhenFilesChanged,
    };
    let run = session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_check_on(runner, &ask, Some("one"), checks, unanswered)
            .unwrap()
            .run
    });
    let words = run.in_words();
    assert!(
        words.starts_with("the check gate on `one` alone gave no verdict and did not run"),
        "{words}"
    );
    assert_eq!(session.started(), 0);
}

#[test]
fn all_the_needed_checks_stop_at_one_that_is_not_ready_and_go_on_past_it_when_asked() {
    let harness = harness();
    harness.check_ends("other", vec![exited(0)]);
    let other = || OperatorCheck::from(run_check("other", "other"));
    let mut session = session(&harness, [needs_the_job(), other()]);
    let run = all_needed(&mut session, false);
    assert_eq!((run.not_ready.len(), run.ended.len()), (1, 0));
    assert_eq!(run.left, [GATE, "other"]);
    assert!(!run.all_passed());
    let words = run.in_words();
    assert!(
        words.contains("Not all of them passed")
            && words.contains("- the check gate gave no verdict and did not run: ")
            && words.contains("start the job install"),
        "{words}"
    );
    assert_eq!(session.started(), 0);

    let run = all_needed(&mut session, true);
    assert_eq!((run.not_ready.len(), run.ended.len()), (1, 1));
    assert_eq!(run.left, [GATE]);

    install(&harness.root);
    assert!(all_needed(&mut session, false).all_passed());
    assert_eq!(session.started(), 2);
}

#[test]
fn a_check_for_each_package_asks_in_the_name_of_its_package() {
    let harness = harness();
    for package in ["a", "b"] {
        let dir = harness.root.join("crates").join(package);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
        )
        .unwrap();
        std::fs::write(dir.join("src/lib.rs"), "").unwrap();
    }
    std::fs::write(
        harness.root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n",
    )
    .unwrap();
    install(&harness.root.join("crates/a"));
    let mut check = run_check("tests", GATE);
    check.command.push(String::from("{package}"));
    let check = OperatorCheck::from(check)
        .for_each_package(EachPackage::of_cargo())
        .unwrap()
        .only_when_ready(Readiness::told_by(
            ["test", "-e", "{directory}/installed"],
            Remedy::words("Install {package} in {directory}."),
        ))
        .unwrap();
    for package in ["a", "b"] {
        harness.check_ends(&format!("{GATE} {package}"), vec![exited(0)]);
    }
    let mut session = session(&harness, [check]);
    let run = all_needed(&mut session, true);
    let passed: Vec<&str> = run.ended.iter().map(|ended| ended.check.as_str()).collect();
    assert_eq!(passed, ["tests:a"]);
    let words = run.in_words();
    assert!(
        words.contains("`test -e crates/b/installed` failed (exit 1) and printed nothing")
            && words.contains("What to do: Install b in crates/b."),
        "{words}"
    );
}

#[test]
fn in_another_work_tree_the_command_of_the_job_is_given_since_the_job_runs_elsewhere() {
    let harness = harness();
    let other = harness.root.with_file_name("other-tree");
    let path = other.to_str().unwrap();
    git(
        &harness.root,
        &["worktree", "add", "-q", "-b", "other", path],
    );
    install(&harness.root);
    let mut session = session(&harness, [needs_the_job()]);
    let (there, _) = session
        .scope
        .in_the_tree(&harness.state_dir, Some(&other))
        .unwrap();
    session.scope = there;
    let run = session.runs();
    let OwnerCheckRun::NotReady { not_ready, .. } = &run else {
        panic!("{run:?}");
    };
    assert_eq!(
        not_ready.what_to_do,
        WhatToDo::RunAsTheJobDoes {
            job: String::from(INSTALL),
            command: vec![String::from(GATE)],
            tree: other.canonicalize().unwrap(),
        }
    );
    assert_eq!(session.started(), 0);
}

#[test]
fn what_tells_that_a_check_is_ready_is_refused_when_it_cannot_be_asked_or_names_no_remedy() {
    let words = || Remedy::words("Install.");
    let over = READY_LIMIT_AT_MOST + SignedDuration::from_secs(1);
    for (readiness, why) in [
        (Readiness::told_by([""; 0], words()), "it has no command"),
        (
            Readiness::installed_as_locked("a.lock", "", words()),
            "lacks a file to compare",
        ),
        (shell("true", Remedy::words(" ")), "what to do"),
        (shell("true", Remedy::job("")), "what to do"),
        (shell("true", words()).within(over), "at most 1m"),
        (
            shell("true", words()).within(SignedDuration::ZERO),
            "more than 0s",
        ),
    ] {
        let refused = OperatorCheck::from(run_check(GATE, GATE))
            .only_when_ready(readiness)
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("the check gate") && refused.contains(why),
            "{refused}"
        );
    }
}
