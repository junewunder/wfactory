#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::Path;

use jiff::SignedDuration;
use lane::{
    AllNeededAsk, Ask, BeforeAsk, BeforeRun, Check, CheckTarget, Clock, Cx, EachPackage,
    FilesCopies, HoldsBy, MustRunTests, NeededChecks, OnTheseFiles, OperatorCheck, OwnerCheckRun,
    OwnerScope, PARTS_AT_A_STOP, Repo, RunAsk, RunCheck, Said, Unanswered, Verdict, session_scope,
};
use support::owner_session::{OwnerSession, RUNNING};
use support::{Harness, SessionPlan, exited, git, open_session, run_check};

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

fn tests() -> OperatorCheck {
    OperatorCheck::from(tests_with(&["tests-of", "{package}"]))
        .for_each_package(EachPackage::of_cargo())
        .unwrap()
}

fn session(harness: &Harness, checks: Vec<OperatorCheck>) -> OwnerSession<'_> {
    let mut session = OwnerSession::of(harness);
    session.scope = session.scope.with_checks(checks);
    session
}

fn needed(harness: &Harness, checks: Vec<OperatorCheck>) -> NeededChecks {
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
    let narrower = OperatorCheck::from(tests_with(&["tests-in", "{directory}"]))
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
            restart: lane::Restart::WhenFilesChanged,
        };
        session.with_runner(|scope, runner, checks, unanswered| {
            let answer = scope.run_check(runner, &ask, checks, unanswered);
            answer.map(|answer| answer.run)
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
    let refused = OperatorCheck::from(tests_with(&["cargo", "test"]))
        .for_each_package(EachPackage::of_javascript())
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("{package}") && refused.contains("{directory}"),
        "{refused}"
    );
}

const IN_C: &str = "crates/c/src/lib.rs";
const OF_B: &str = "tests-of b";
const FIVE_MINUTES: SignedDuration = SignedDuration::from_mins(5);

fn starts_of_b(harness: &Harness) -> usize {
    let starts = harness.os.starts();
    starts
        .iter()
        .filter(|spec| spec.command.join(" ") == OF_B)
        .count()
}

fn by_package() -> OperatorCheck {
    OperatorCheck::from(tests_with(&["tests-of", "{package}"]))
        .for_each_package(EachPackage::of_cargo().pass_holds_by_its_files())
        .unwrap()
}

fn asks_on(
    session: &mut OwnerSession<'_>,
    target: Option<&str>,
    restart: bool,
    wait: SignedDuration,
) -> OwnerCheckRun {
    session.harness.clock.advance(SignedDuration::from_secs(1));
    let ask = RunAsk {
        check: String::from("tests:b"),
        wait,
        restart: if restart {
            lane::Restart::Always
        } else {
            lane::Restart::WhenFilesChanged
        },
    };
    session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_check_on(runner, &ask, target, checks, unanswered)
            .unwrap()
            .run
    })
}

fn b_is_asked_for(session: &mut OwnerSession<'_>) -> OwnerCheckRun {
    asks_on(session, None, false, FIVE_MINUTES)
}

fn b_passes(session: &mut OwnerSession<'_>) -> jobs::JobId {
    let run = b_is_asked_for(session);
    assert_eq!(run.verdict(), "pass", "{run:?}");
    run.job().unwrap()
}

fn answered_by(run: &OwnerCheckRun) -> (jobs::JobId, HoldsBy) {
    match run {
        OwnerCheckRun::AlreadyPassed { earlier, .. } => (earlier.job, earlier.holds_by),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_pass_holds_after_an_edit_in_a_package_it_does_not_depend_on_and_the_answer_says_by_what() {
    let harness = b_on_a_and_c();
    harness.check_ends(OF_B, vec![exited(0)]);
    let mut session = session(&harness, vec![by_package()]);
    let job = b_passes(&mut session);
    assert_eq!(
        answered_by(&b_is_asked_for(&mut session)),
        (job, HoldsBy::ExactFiles)
    );
    writes(&harness.root, IN_C, "pub fn new() {}\n");
    let again = b_is_asked_for(&mut session);
    assert_eq!(answered_by(&again), (job, HoldsBy::PackageFiles));
    let words = again.in_words();
    assert!(
        words.starts_with(
            "the check tests:b was not run: it already passed on these files of its package"
        ) && words.contains("no gate takes this pass")
            && !words.contains("exactly these files"),
        "{words}"
    );
    assert_eq!(session.started(), 1);

    writes(&harness.root, IN_A, "pub fn new() {}\n");
    let of_a = b_passes(&mut session);
    assert_ne!(of_a, job);
    writes(&harness.root, IN_A, "");
    writes(&harness.root, "crates/c/more.txt", "");
    assert_eq!(answered_by(&b_is_asked_for(&mut session)).0, job);
    assert_eq!(session.started(), 2);
}

#[test]
fn a_pass_answers_only_for_exact_files_where_the_factory_has_not_switched_it_on() {
    let harness = b_on_a_and_c();
    harness.check_ends(OF_B, vec![exited(0)]);
    let mut session = session(&harness, vec![tests()]);
    b_passes(&mut session);
    writes(&harness.root, IN_C, "pub fn new() {}\n");
    b_passes(&mut session);
    assert_eq!(session.started(), 2);
}

#[test]
fn a_dependency_added_after_the_pass_and_a_changed_lockfile_end_it() {
    let on_c = format!("{ON_A}c = {{ path = \"../c\" }}\n");
    let harness = b_on_a_and_c();
    harness.check_ends(OF_B, vec![exited(0)]);
    let mut session = session(&harness, vec![by_package()]);
    b_passes(&mut session);
    writes_package(&harness.root, "b", &on_c);
    b_passes(&mut session);
    writes(&harness.root, IN_C, "pub fn new() {}\n");
    b_passes(&mut session);
    writes(&harness.root, "Cargo.lock", "version = 4\n# moved\n");
    b_passes(&mut session);
    assert_eq!(session.started(), 4);
}

#[test]
fn restart_runs_it_regardless_and_the_pass_stays_aside_until_a_new_verdict() {
    let harness = b_on_a_and_c();
    harness.check_ends(OF_B, vec![exited(0)]);
    let mut session = session(&harness, vec![by_package()]);
    let first = b_passes(&mut session);
    writes(&harness.root, IN_C, "pub fn new() {}\n");
    assert_eq!(answered_by(&b_is_asked_for(&mut session)).0, first);

    harness.check_ends(OF_B, vec![exited(127)]);
    let restarted = asks_on(&mut session, None, true, FIVE_MINUTES);
    assert_eq!(restarted.verdict(), "no_verdict");
    harness.check_ends(OF_B, vec![exited(0)]);
    writes(&harness.root, IN_C, "pub fn newer() {}\n");
    let second = b_passes(&mut session);
    assert!(
        second != first,
        "the pass was set aside for these files of the package"
    );
    writes(&harness.root, IN_C, "pub fn newest() {}\n");
    assert_eq!(answered_by(&b_is_asked_for(&mut session)).0, second);
    assert_eq!(session.started(), 3);
}

#[test]
fn a_failure_on_the_same_files_of_the_package_ends_its_pass_also_for_a_target() {
    let harness = b_on_a_and_c();
    let on_one = CheckTarget {
        description: String::from("one"),
        args: |_, target| Ok(vec![target.to_owned()]),
    };
    let mut check = by_package().on_a_target(on_one);
    check.run.must_run_tests = MustRunTests::Never;
    let mut session = session(&harness, vec![check]);
    harness.check_ends(OF_B, vec![exited(0)]);
    harness.check_ends("tests-of b one", vec![exited(1)]);
    b_passes(&mut session);
    writes(&harness.root, IN_C, "pub fn new() {}\n");
    let part = |session: &mut OwnerSession<'_>, restart| {
        asks_on(session, Some("one"), restart, FIVE_MINUTES)
    };
    assert_eq!(
        answered_by(&part(&mut session, false)).1,
        HoldsBy::PackageFiles
    );
    assert_eq!(part(&mut session, true).verdict(), "fail");
    writes(&harness.root, IN_C, "pub fn newer() {}\n");
    assert_eq!(part(&mut session, false).verdict(), "fail");

    harness.check_ends(OF_B, vec![exited(1)]);
    assert_eq!(
        asks_on(&mut session, None, true, FIVE_MINUTES).verdict(),
        "fail"
    );
    writes(&harness.root, IN_C, "pub fn newest() {}\n");
    assert_eq!(b_is_asked_for(&mut session).verdict(), "fail");
}

#[test]
fn needed_checks_what_is_staged_and_what_was_verified_take_the_pass_and_say_by_what_it_holds() {
    let harness = b_on_a_and_c();
    writes(&harness.root, "crates/b/src/lib.rs", "pub fn new() {}\n");
    let run = |command: &str| harness.check_ends(command, vec![exited(0)]);
    run(OF_B);
    run("tests-of c");
    let mut session = session(&harness, vec![by_package()]);
    let job = b_passes(&mut session);
    writes(&harness.root, IN_C, "pub fn new() {}\n");
    let repo = Repo::new(&harness.root);
    let all = AllNeededAsk {
        wait: FIVE_MINUTES,
        go_on: false,
    };
    let ran = session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_all_needed(runner, &repo, all, checks, unanswered)
            .unwrap()
    });
    assert!(ran.all_passed(), "{ran:?}");
    let words = ran.in_words();
    assert!(
        words.contains("All of them passed, some only by the files of their packages"),
        "{words}"
    );
    assert_eq!(starts_of_b(&harness), 1);
    let OnTheseFiles::Passed(of_b) = &ran.needed.checks[0].on_these_files else {
        panic!("{ran:?}");
    };
    assert_eq!((of_b.job, of_b.holds_by), (job, HoldsBy::PackageFiles));
    let words = ran.needed.in_words();
    assert!(
        words.contains("passed on these files of its package"),
        "{words}"
    );

    writes(&harness.root, IN_C, "pub fn newer() {}\n");
    let of_c = RunAsk {
        check: String::from("tests:c"),
        wait: FIVE_MINUTES,
        restart: lane::Restart::WhenFilesChanged,
    };
    session.with_runner(|scope, runner, checks, unanswered| {
        scope.run_check(runner, &of_c, checks, unanswered).unwrap()
    });
    let verified = session
        .scope
        .verified(
            &mut harness.store(),
            &*harness.os,
            harness.clock.now(),
            &repo,
            &session.checks,
            PARTS_AT_A_STOP,
        )
        .unwrap();
    let holds: Vec<_> = verified.checked.iter().map(|line| line.holds_by).collect();
    assert_eq!(
        holds,
        [Some(HoldsBy::PackageFiles), Some(HoldsBy::ExactFiles)]
    );
    assert!(
        verified
            .headline
            .contains("some only by the files of their packages")
            && verified
                .in_words()
                .contains(", on these files of its package"),
        "{}",
        verified.in_words()
    );
    assert_eq!(
        verified.at_a_stop(),
        "Checked on these files: tests:c. Checked only on the files of their packages, while other files differ: tests:b."
    );
    let mut many = verified.clone();
    many.checked = [verified.checked.clone(), verified.checked, many.checked].concat();
    assert_eq!(
        many.at_a_stop(),
        "Checked on these files: 3 of 6. Checked only on the files of their packages, while other files differ: 3."
    );

    git(&harness.root, &["add", "-A"]);
    let staged = session.scope.files_staged_in_gits_index().unwrap();
    let staged = staged.needed_checks(&mut harness.store()).unwrap();
    assert!(
        staged
            .iter()
            .all(|one| matches!(one.on_these_files, OnTheseFiles::Passed(_))),
        "{staged:?}"
    );
}

#[test]
fn a_units_gate_runs_the_check_on_files_a_session_is_answered_for_by_its_package() {
    let harness = b_on_a_and_c();
    harness.check_ends(OF_B, vec![exited(0)]);
    let mut before = session(&harness, vec![by_package()]);
    let job = b_passes(&mut before);
    harness.plan(SessionPlan::writes(IN_C, "pub fn new() {}\n"));
    let claim = harness.claim("change c");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("change c")).unwrap()
    else {
        panic!("the session did not finish");
    };
    git(&harness.root, &["checkout", "-q", candidate.commit()]);
    assert_eq!(
        answered_by(&b_is_asked_for(&mut before)),
        (job, HoldsBy::PackageFiles)
    );
    assert_eq!(starts_of_b(&harness), 1);
    let gate = RunCheck {
        name: String::from("tests:b"),
        ..tests_with(&["tests-of", "b"])
    };
    let verdict = cx
        .check(&workspace, &candidate, &[Check::Run(gate)])
        .unwrap();
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(starts_of_b(&harness), 2);
}

#[test]
fn an_edit_in_a_submodule_outside_every_package_ends_the_pass() {
    let harness = b_on_a_and_c();
    support::commit_nested_submodules(&harness.root, harness.dir.path());
    harness.check_ends(OF_B, vec![exited(0)]);
    let mut session = session(&harness, vec![by_package()]);
    let job = b_passes(&mut session);
    writes(&harness.root, IN_C, "pub fn new() {}\n");
    assert_eq!(
        answered_by(&b_is_asked_for(&mut session)),
        (job, HoldsBy::PackageFiles)
    );
    writes(&harness.root.join(support::SUBMODULE), "new.txt", "new\n");
    assert_ne!(b_passes(&mut session), job);
    assert_eq!(session.started(), 2);
}

fn of_b() -> RunCheck {
    RunCheck {
        name: String::from("tests:b"),
        ..tests_with(&["tests-of", "b"])
    }
}

fn b_must_run_after_an_edit_in_c(session: &mut OwnerSession<'_>, pass: jobs::JobId) {
    let harness = session.harness;
    writes(&harness.root, IN_C, "pub fn after_the_failure() {}\n");
    git(&harness.root, &["add", "-A"]);
    let staged = session.scope.files_staged_in_gits_index().unwrap();
    let staged = staged.needed_checks(&mut harness.store()).unwrap();
    assert!(
        staged
            .iter()
            .all(|one| !matches!(one.on_these_files, OnTheseFiles::Passed(_))),
        "{staged:?}"
    );
    harness.check_ends(OF_B, vec![exited(0)]);
    let anew = b_passes(session);
    assert_ne!(anew, pass);
    writes(&harness.root, IN_C, "pub fn after_the_new_pass() {}\n");
    assert_eq!(
        answered_by(&b_is_asked_for(session)),
        (anew, HoldsBy::PackageFiles),
        "a pass later than the failure holds"
    );
}

#[test]
fn a_units_gate_that_fails_on_the_same_files_of_the_package_ends_its_pass() {
    for on_the_files_of_the_pass in [true, false] {
        let harness = b_on_a_and_c();
        harness.check_ends(OF_B, vec![exited(0)]);
        let mut session = session(&harness, vec![by_package()]);
        writes(&harness.root, "crates/b/src/lib.rs", "pub fn new() {}\n");
        git(&harness.root, &["commit", "-q", "-am", "change b"]);
        git(&harness.root, &["push", "-q", "origin", "HEAD:main"]);
        if on_the_files_of_the_pass {
            writes(&harness.root, IN_C, "pub fn new() {}\n");
        }
        let pass = b_passes(&mut session);
        git(&harness.root, &["checkout", "-q", "--", "."]);

        harness.plan(SessionPlan::writes(IN_C, "pub fn new() {}\n"));
        let claim = harness.claim("change c");
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let Said::Done { candidate, .. } =
            cx.session(&workspace, &support::ask("change c")).unwrap()
        else {
            panic!("the session did not finish");
        };
        harness.clock.advance(SignedDuration::from_secs(1));
        harness.check_ends(OF_B, vec![exited(1)]);
        let stricter = RunCheck {
            time_limit: SignedDuration::from_secs(30),
            ..of_b()
        };
        let verdict = cx
            .check(&workspace, &candidate, &[Check::Run(stricter)])
            .unwrap();
        assert!(matches!(verdict, Verdict::Fail(_)), "{verdict:?}");
        assert_eq!(starts_of_b(&harness), 2);
        b_must_run_after_an_edit_in_c(&mut session, pass);
    }
}

#[test]
fn a_units_session_whose_run_fails_on_the_same_files_of_the_package_ends_its_pass() {
    let harness = b_on_a_and_c();
    harness.check_ends(OF_B, vec![exited(0)]);
    let mut session = session(&harness, vec![by_package()]);
    let pass = b_passes(&mut session);

    let claim = harness.claim("change c");
    let mut store = harness.store();
    let workspace = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &claim).workspace().unwrap()
    };
    writes(&workspace.path, IN_C, "pub fn new() {}\n");
    let ask = Ask {
        may_run: vec![of_b()],
        ..support::ask("change c")
    };
    let effect = open_session(&harness, &claim, &ask);
    let scope = session_scope(
        &store,
        &harness.state_dir,
        claim.unit.id,
        claim.attempt,
        effect,
    )
    .unwrap();
    harness.clock.advance(SignedDuration::from_secs(1));
    harness.check_ends(OF_B, vec![exited(1)]);
    let env = BTreeMap::new();
    let asked = RunAsk {
        check: String::from("tests:b"),
        wait: FIVE_MINUTES,
        restart: lane::Restart::WhenFilesChanged,
    };
    let ran = scope
        .run_check(
            &mut support::runner(&mut store, &harness, &env),
            &asked,
            &mut Unanswered::new(),
        )
        .unwrap();
    assert_eq!(ran.verdict(), "fail", "{ran:?}");
    b_must_run_after_an_edit_in_c(&mut session, pass);
}

#[test]
fn a_run_before_the_change_that_fails_on_the_same_files_of_the_package_ends_its_pass() {
    let harness = b_on_a_and_c();
    harness.check_ends(OF_B, vec![exited(0)]);
    let mut session = session(&harness, vec![by_package()]);
    let pass = b_passes(&mut session);
    writes(&harness.root, IN_A, "pub fn new() {}\n");
    harness.check_does(OF_B, |spec| {
        std::fs::write(&spec.output, "test old ... FAILED\n").unwrap();
        vec![exited(1)]
    });
    assert_eq!(b_is_asked_for(&mut session).verdict(), "fail");
    let ask = BeforeAsk {
        check: String::from("tests:b"),
        wait: FIVE_MINUTES,
        restart: true,
    };
    let repo = Repo::new(&harness.root);
    let before = session.with_runner(|scope, runner, checks, unanswered| {
        let copies = &mut FilesCopies::new();
        scope
            .run_before_the_change(runner, &repo, &ask, (checks, copies, unanswered), None)
            .unwrap()
    });
    assert!(matches!(before, BeforeRun::Told(_)), "{before:?}");
    assert_eq!(starts_of_b(&harness), 3);
    writes(&harness.root, IN_A, "");
    b_must_run_after_an_edit_in_c(&mut session, pass);
}

#[test]
fn a_failure_on_other_files_of_the_package_leaves_its_pass() {
    let harness = b_on_a_and_c();
    harness.check_ends(OF_B, vec![exited(0)]);
    let mut by_package = session(&harness, vec![by_package()]);
    let pass = b_passes(&mut by_package);
    writes(&harness.root, IN_A, "pub fn new() {}\n");
    harness.check_ends(OF_B, vec![exited(1)]);
    let mut exact = session(&harness, vec![tests()]);
    assert_eq!(b_is_asked_for(&mut exact).verdict(), "fail");
    writes(&harness.root, IN_A, "");
    writes(&harness.root, IN_C, "pub fn new() {}\n");
    assert_eq!(
        answered_by(&b_is_asked_for(&mut by_package)),
        (pass, HoldsBy::PackageFiles)
    );
}

#[test]
fn a_word_with_places_is_the_typed_one_only_where_each_place_is_filled() {
    for (word, typed, is_it) in [
        ("test", "test", true),
        ("test", "tests", false),
        ("{package}", "web", true),
        ("{package}", "", false),
        ("--prefix={directory}", "--prefix=apps/web", true),
        ("--prefix={directory}", "--prefix=", false),
        ("cd {directory} && x -p {package}", "cd a && x -p b", true),
        ("cd {directory} && x -p {package}", "cd a && y -p b", false),
        ("{directory}/{package}.txt", "é/é.txt", true),
        ("{directory}/{package}.txt", "/a.txt", false),
        ("a{package}a", "a", false),
        ("--filter={target}", "--filter=packages/a", true),
        ("--filter={target}", "--only=packages/a", false),
    ] {
        assert_eq!(
            lane::is_the_word_with_its_places_filled(word, typed),
            is_it,
            "{word} {typed}"
        );
    }
}
