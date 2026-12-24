#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{
    AskedAbout, CheckedLine, Clock, Error, OwnerCheck, Places, Repo, VERIFIED_PARTS, Verified,
    VerifiedLine, VerifiedPart,
};
use serde_json::{Value, json};
use support::owner_session::{GATE, NOTES, RUNNING, Session, unit_judged};
use support::{Harness, exited, git, run_check};

const NOTHING: &str = "Nothing about these changes was checked";

fn verified_by(session: &Session<'_>, parts: &[VerifiedPart]) -> Verified {
    session
        .scope
        .verified(
            &mut session.harness.store(),
            &*session.harness.os,
            session.harness.clock.now(),
            &Repo::new(&session.harness.root),
            &session.checks,
            parts,
        )
        .unwrap()
}

fn verified(session: &Session<'_>) -> Verified {
    verified_by(session, &VERIFIED_PARTS)
}

fn for_a_pull_request(session: &Session<'_>) -> String {
    let harness = session.harness;
    let places = Places::of(&harness.state_dir, Some(&harness.root)).unwrap();
    verified(session).for_a_pull_request(&places)
}

fn listed(verified: &Verified) -> [usize; 3] {
    [
        verified.checked.len(),
        verified.failed.len(),
        verified.not_checked.len(),
    ]
}

fn only_reason(verified: &Verified) -> Value {
    assert_eq!(listed(verified), [0, 0, 1], "{verified:?}");
    assert!(verified.headline.starts_with(NOTHING), "{verified:?}");
    serde_json::to_value(&verified.not_checked[0]).unwrap()
}

fn tree_of(harness: &Harness) -> String {
    git(&harness.root, &["add", "-A"]);
    git(&harness.root, &["write-tree"])
}

#[test]
fn a_pass_then_an_edit_moves_the_check_to_not_checked_with_how_many_files_changed() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, exited(0)]);
    let mut session = Session::of(&harness);
    session.writes(NOTES, "one\n");
    let job = session.runs().job().unwrap();

    let passed = verified(&session);
    assert_eq!(listed(&passed), [1, 0, 0]);
    let line = &passed.checked[0];
    assert_eq!(line.what, GATE);
    assert_eq!(line.run.as_ref().unwrap().job, job);
    assert!(line.took.unwrap() > SignedDuration::ZERO, "{line:?}");
    let words = passed.in_words();
    assert!(
        words.starts_with("Every check these changes call for passed")
            && words.contains("Checked:\n- gate: passed at ")
            && words.contains("Failed: none.\nNot checked: none."),
        "{words}"
    );

    session.writes(NOTES, "two\n");
    let edited = verified(&session);
    let reason = only_reason(&edited);
    assert_eq!(reason["reason"], "ran_on_earlier_files");
    assert_eq!(reason["ran"]["verdict"], "passed");
    assert_eq!(reason["files_changed_since"], 1);
    let words = edited.in_words();
    assert!(
        words.contains("Checked: none.")
            && words.contains("on earlier files, 1 file changed since"),
        "{words}"
    );
    session.writes("more.txt", "new\n");
    assert!(
        verified(&session)
            .in_words()
            .contains("2 files changed since")
    );

    session.writes(NOTES, "one\n");
    std::fs::remove_file(harness.root.join("more.txt")).unwrap();
    assert_eq!(listed(&verified(&session)), [1, 0, 0]);
}

#[test]
fn a_pass_for_one_target_of_a_check_is_no_run_of_the_check() {
    let harness = Harness::new();
    harness.check_ends("gate --test one", vec![exited(0)]);
    let mut session = Session::of(&harness);
    session.writes(NOTES, "one\n");
    session.with_runner(|scope, runner, _, unanswered| {
        let target = [String::from("--test"), String::from("one")];
        let job = scope
            .start_job_with(runner, "gate as a job", &target, SignedDuration::ZERO)
            .unwrap()
            .job()
            .unwrap();
        scope
            .job(runner, job, SignedDuration::from_mins(5), unanswered)
            .unwrap();
    });
    assert_eq!(only_reason(&verified(&session))["reason"], "never_ran");

    let claim = harness.claim("a unit that ran one target under the check's name");
    let files = tree_of(&harness);
    unit_judged(
        &harness,
        &claim,
        0,
        &[GATE, "--test", "one"],
        &json!({"tree": files, "verdict": "pass"}),
    );
    assert_eq!(only_reason(&verified(&session))["reason"], "never_ran");
}

#[test]
fn with_nothing_passed_the_first_line_says_that_nothing_was_checked() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(1)]);
    let mut session = Session::of(&harness);
    session.writes(NOTES, "one\n");
    let first_lines = |session: &Session<'_>| {
        let said = verified(session).in_words();
        said.lines().next().unwrap().to_owned()
    };
    assert!(first_lines(&session).starts_with(NOTHING));
    assert!(for_a_pull_request(&session).contains(NOTHING));

    session.runs();
    let failed = verified(&session);
    assert_eq!(listed(&failed), [0, 1, 0]);
    assert_eq!(failed.failed[0].why, "exit 1");
    let first = first_lines(&session);
    assert!(
        first.starts_with(NOTHING) && first.contains("failed: 1"),
        "{first}"
    );
}

#[test]
fn with_no_change_it_says_so_and_claims_nothing() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut session = Session::of(&harness);
    session.runs();
    let nothing = verified(&session);
    assert_eq!((nothing.changed, listed(&nothing)), (0, [0, 0, 0]));
    for said in [nothing.in_words(), for_a_pull_request(&session)] {
        assert!(said.contains("there is no change to check"), "{said}");
        assert!(!said.contains("passed"), "{said}");
    }
}

#[test]
fn the_pull_request_form_holds_no_path_outside_the_repository() {
    let harness = Harness::new();
    let mut session = Session::of(&harness);
    session.scope.may_run = vec![
        OwnerCheck::from(run_check(GATE, GATE))
            .covers([NOTES])
            .unwrap(),
    ];
    session.writes(NOTES, "one\n");
    session.writes("loose `one`.txt", "new\n");
    harness.check_ends(GATE, vec![exited(1)]);
    let job = session.runs().job().unwrap();
    let inside = harness.root.join("src/a.rs");
    let claim = harness.claim("a unit that failed on the same files");
    let files = tree_of(&harness);
    unit_judged(
        &harness,
        &claim,
        0,
        &[GATE],
        &json!({
            "tree": files,
            "verdict": "fail",
            "why": "exit 1",
            "job": job,
            "failures": [
                format!("{}: inside", inside.display()),
                "/home/ada/secret.rs: outside",
                "(at=../other/b.rs) beside",
            ],
        }),
    );
    let here = verified(&session);
    assert_eq!(listed(&here), [0, 1, 1]);
    assert_eq!(here.failed[0].failures.len(), 3);
    assert!(here.in_words().contains("/home/ada/secret.rs: outside"));

    let said = for_a_pull_request(&session);
    assert!(
        said.contains("`src/a.rs: inside`") && said.contains("`loose 'one'.txt`"),
        "{said}"
    );
    for outside in [
        harness.dir.path().to_str().unwrap(),
        "/home/ada",
        "../",
        "Full output",
    ] {
        assert!(!said.contains(outside), "{outside}: {said}");
    }
}

#[test]
fn a_run_that_settled_nothing_says_why() {
    let harness = Harness::new();
    let mut session = Session::of(&harness);
    session.writes(NOTES, "one\n");
    harness.check_ends(GATE, vec![exited(127)]);
    session.runs();
    let reason = only_reason(&verified(&session));
    assert_eq!(reason["reason"], "no_verdict");
    assert_eq!(reason["why"], "could not run: exit 127");

    let elsewhere = only_reason(&verified(&Session::of(&harness)));
    assert_eq!(elsewhere["reason"], "ran_on_unknown_files");
    assert_eq!(elsewhere["ran"]["verdict"], "no_verdict");

    harness.check_does(GATE, |spec| {
        std::fs::write(spec.dir.join("made.txt"), "made by the check\n").unwrap();
        vec![exited(0)]
    });
    session.runs();
    assert_eq!(
        only_reason(&verified(&session))["reason"],
        "passed_while_files_changed"
    );

    harness.check_ends(GATE, vec![exited(0)]);
    session.runs();
    assert_eq!(listed(&verified(&session)), [1, 0, 0]);
    harness.check_ends(GATE, vec![exited(127)]);
    session.restarts();
    assert_eq!(only_reason(&verified(&session))["reason"], "pass_set_aside");
}

#[test]
fn a_run_still_going_is_not_checked_yet_whoever_asks() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let mut session = Session::of(&harness);
    session.writes(NOTES, "one\n");
    let job = session.looks().job().unwrap();
    for (asks, started_on) in [
        (&session, "as_they_stand"),
        (&Session::of(&harness), "unknown"),
    ] {
        let reason = only_reason(&verified(asks));
        assert_eq!(
            reason,
            json!({"what": GATE, "reason": "not_heard_yet", "job": job, "started_on": started_on})
        );
    }
}

#[test]
fn a_units_pass_counts_as_earlier_files_only_on_a_commit_behind_this_one() {
    let harness = Harness::new();
    let session = Session::of(&harness);
    let base = git(&harness.root, &["rev-parse", "HEAD^{tree}"]);
    let claim = harness.claim("a unit");
    session.writes(NOTES, "never committed here\n");
    let elsewhere = tree_of(&harness);
    session.writes(NOTES, "one\n");
    let pass = |seq, tree: &str| {
        unit_judged(
            &harness,
            &claim,
            seq,
            &[GATE],
            &json!({"tree": tree, "verdict": "pass"}),
        );
    };
    pass(0, &elsewhere);
    assert_eq!(only_reason(&verified(&session))["reason"], "never_ran");
    pass(1, &base);
    let reason = only_reason(&verified(&session));
    assert_eq!(reason["reason"], "ran_on_earlier_files");
    assert_eq!(reason["files_changed_since"], 1);
}

#[test]
fn another_part_adds_its_lines_to_the_same_lists() {
    fn looked_at(about: &mut AskedAbout<'_>) -> Result<Vec<VerifiedLine>, Error> {
        assert_eq!(about.needed.changed, 1);
        Ok(vec![VerifiedLine::Checked(CheckedLine {
            what: String::from("the page, looked at by a person"),
            at: support::start(),
            took: None,
            run: None,
        })])
    }
    let harness = Harness::new();
    let session = Session::of(&harness);
    session.writes(NOTES, "one\n");
    let [checks, uncovered] = VERIFIED_PARTS;
    let said = verified_by(&session, &[checks, uncovered, looked_at]);
    assert_eq!(listed(&said), [1, 0, 1]);
    let words = said.in_words();
    assert!(
        words.starts_with("Only part of what these changes call for passed")
            && words.contains("- the page, looked at by a person: passed at ")
            && words.contains("- gate: never run"),
        "{words}"
    );
}

#[test]
fn asking_runs_nothing_and_leaves_the_checkout_and_the_record_as_they_were() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut session = Session::of(&harness);
    session.writes(NOTES, "one\n");
    session.runs();
    session.writes(NOTES, "two\n");
    let stands = || {
        let rows: i64 = harness
            .sql()
            .query_row(
                "SELECT (SELECT count(*) FROM job) + (SELECT count(*) FROM transition) + (SELECT count(*) FROM effect)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (
            rows,
            harness.os.starts().len(),
            std::fs::read(harness.root.join(".git/index")).unwrap(),
            git(&harness.root, &["for-each-ref"]),
        )
    };
    let before = stands();
    verified(&session);
    for_a_pull_request(&session);
    assert_eq!(stands(), before);
}
