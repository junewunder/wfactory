#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{
    Ask, AskedAbout, CheckRun, CheckedLine, Clock, Cx, DecidingFiles, Error, MustRunTests,
    NO_TEST_RAN, OperatorCheck, PATH_OUTSIDE_THE_CHECKOUT, Places, Repo, RunAsk, VERIFIED_PARTS,
    Verified, VerifiedLine, VerifiedPart, session_scope,
};
use serde_json::{Value, json};
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING, unit_judged};
use support::{Harness, ask, exited, git, open_session, run_check};
use tracker::Claim;

const CUT_NOTE: &str = "wf took 9000 bytes out of the start of this output at 2027-01-15T08:00:00Z, and its last 4000 bytes follow\n";
const NOTHING: &str = "Nothing about these changes was checked";
const OUTPUT_GONE: &str = "exit 0, but no pass was kept of it, and its output was cut or deleted since, so whether a test ran can no longer be told";

fn verified_by(session: &OwnerSession<'_>, parts: &[VerifiedPart]) -> Verified {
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

fn verified(session: &OwnerSession<'_>) -> Verified {
    verified_by(session, VERIFIED_PARTS)
}

fn for_a_pull_request(session: &OwnerSession<'_>) -> String {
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

fn runs_in_its_unit(
    session: &mut OwnerSession<'_>,
    claim: &Claim,
    effect: i64,
    wait: SignedDuration,
) {
    let asked = RunAsk {
        check: String::from(GATE),
        wait,
        restart: lane::Restart::WhenFilesChanged,
    };
    let state_dir = &session.harness.state_dir;
    let answer = session.with_runner(|_, runner, _, unanswered| {
        session_scope(
            runner.store,
            state_dir,
            claim.unit.id,
            claim.attempt,
            effect,
        )
        .unwrap()
        .run_check(runner, &asked, unanswered)
        .unwrap()
    });
    assert!(
        matches!(answer, CheckRun::Ended { .. } | CheckRun::Running { .. }),
        "{answer:?}"
    );
}

fn tree_of(harness: &Harness) -> String {
    git(&harness.root, &["add", "-A"]);
    git(&harness.root, &["write-tree"])
}

#[test]
fn a_pass_then_an_edit_moves_the_check_to_not_checked_with_how_many_files_changed() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, exited(0)]);
    let mut session = OwnerSession::of(&harness);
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
fn a_change_in_a_submodule_or_to_whether_it_is_checked_out_moves_the_check_to_not_checked() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    support::commit_nested_submodules(&harness.root, harness.dir.path());
    let mut session = OwnerSession::of(&harness);
    session.writes(NOTES, "one\n");
    session.runs();
    assert_eq!(listed(&verified(&session)), [1, 0, 0]);

    let edited = harness
        .root
        .join(support::SUBMODULE_IN_IT)
        .join(support::IN_EACH_SUBMODULE);
    std::fs::write(&edited, "two\n").unwrap();
    let on_earlier_files = |session: &OwnerSession<'_>| {
        let reason = only_reason(&verified(session));
        assert_eq!(reason["reason"], "ran_on_earlier_files");
        assert_eq!(reason["files_changed_since"], 1);
    };
    on_earlier_files(&session);
    let (_, reuse) = support::owner_session::passed(&session.runs());
    assert_eq!(reuse, lane::Reuse::ByNoGateWithSubmodulesEdited);
    assert_eq!(listed(&verified(&session)), [1, 0, 0]);
    std::fs::write(&edited, "one\n").unwrap();
    assert_eq!(listed(&verified(&session)), [1, 0, 0]);

    let deinit = ["submodule", "--quiet", "deinit", "-f", support::SUBMODULE];
    git(&harness.root, &deinit);
    on_earlier_files(&session);
    let tree = verified(&session).tree;
    assert_eq!(git(&harness.root, &["cat-file", "-t", &tree]), "tree");
}

#[test]
fn a_units_pass_counts_as_on_these_files_only_when_it_names_the_same_submodules_checked_out() {
    let harness = Harness::new();
    support::commit_nested_submodules(&harness.root, harness.dir.path());
    let session = OwnerSession::of(&harness);
    session.writes(NOTES, "one\n");
    let claim = harness.claim("a unit that passed on the same tree");
    let tree = tree_of(&harness);
    let without_lib = format!(r#"{tree}+{{"not_checked_out":["{}"]}}"#, support::SUBMODULE);
    let with_all = format!("{tree}+{{}}");
    let passed = |seq: i64, files: Option<&str>| {
        let mut said = json!({"tree": tree, "verdict": "pass"});
        if let Some(files) = files {
            said["files"] = json!(files);
        }
        unit_judged(&harness, &claim, seq, &[GATE], &said);
    };
    passed(0, None);
    let reason = only_reason(&verified(&session));
    assert_eq!(reason["reason"], "ran_on_unknown_files");
    passed(1, Some(&without_lib));
    assert_eq!(listed(&verified(&session)), [0, 0, 1]);
    passed(2, Some(&with_all));
    assert_eq!(listed(&verified(&session)), [1, 0, 0]);
}

#[test]
fn a_pass_for_one_target_of_a_check_is_no_run_of_the_check() {
    let harness = Harness::new();
    harness.check_ends("gate --test one", vec![exited(0)]);
    let mut session = OwnerSession::of(&harness);
    session.writes(NOTES, "one\n");
    session.with_runner(|scope, runner, _, unanswered| {
        let target = [String::from("--test"), String::from("one")];
        let job = scope
            .start_job_with(
                runner,
                "gate as a job",
                &target,
                SignedDuration::ZERO,
                &mut lane::Unanswered::new(),
            )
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
    let mut session = OwnerSession::of(&harness);
    session.writes(NOTES, "one\n");
    let first_lines = |session: &OwnerSession<'_>| {
        [verified(session).in_words(), for_a_pull_request(session)]
            .map(|said| said.lines().next().unwrap().to_owned())
    };
    let [here, in_a_pull_request] = first_lines(&session);
    assert!(here.starts_with(NOTHING), "{here}");
    assert_eq!(in_a_pull_request, format!("**{here}**"));

    session.runs();
    let failed = verified(&session);
    assert_eq!(listed(&failed), [0, 1, 0]);
    assert_eq!(failed.failed[0].why, "exit 1");
    let [here, in_a_pull_request] = first_lines(&session);
    assert!(
        here.starts_with(NOTHING) && here.contains("failed: 1"),
        "{here}"
    );
    assert_eq!(in_a_pull_request, format!("**{here}**"));
}

#[test]
fn with_no_change_it_says_so_and_claims_nothing() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut session = OwnerSession::of(&harness);
    session.runs();
    let nothing = verified(&session);
    assert_eq!((nothing.changed, listed(&nothing)), (0, [0, 0, 0]));
    for said in [nothing.in_words(), for_a_pull_request(&session)] {
        let first = said.lines().next().unwrap();
        assert!(first.contains("there is no change to check"), "{said}");
        assert!(!said.contains("passed"), "{said}");
    }
    let at_a_stop = nothing.at_a_stop();
    assert!(
        at_a_stop.starts_with("No check was called for: no file differs"),
        "{at_a_stop}"
    );
}

#[test]
fn the_pull_request_form_holds_no_path_outside_the_repository() {
    let harness = Harness::new();
    let mut session = OwnerSession::of(&harness);
    session.scope.may_run = vec![
        OperatorCheck::from(run_check(GATE, GATE))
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
                "cannot open '../other repo/secret.rs': gone",
                "cannot open 'src/my dir/../../../other repo/secret.rs' twice",
                "cannot open \u{2018}../ada's repo/secret.rs\u{2019}, nor \u{2018}/srv/ada's repo/secret.rs\u{2019}",
                "said \"no\" of ../other\\ repo/secret.rs: gone",
                "cut off in '../other repo/secr",
            ],
        }),
    );
    let here = verified(&session);
    assert_eq!(listed(&here), [0, 1, 1]);
    assert_eq!(here.failed[0].failures.len(), 8);
    assert!(here.in_words().contains("/home/ada/secret.rs: outside"));

    let said = for_a_pull_request(&session);
    assert!(
        said.contains("`src/a.rs: inside`") && said.contains("`loose 'one'.txt`"),
        "{said}"
    );
    for kept in [
        format!("`cannot open '{PATH_OUTSIDE_THE_CHECKOUT}': gone`"),
        format!("`cannot open '{PATH_OUTSIDE_THE_CHECKOUT}' twice`"),
        format!(
            "`cannot open \u{2018}{PATH_OUTSIDE_THE_CHECKOUT}\u{2019}, nor \u{2018}{PATH_OUTSIDE_THE_CHECKOUT}\u{2019}`"
        ),
        format!("`said \"no\" of {PATH_OUTSIDE_THE_CHECKOUT} gone`"),
        format!("`cut off in '{PATH_OUTSIDE_THE_CHECKOUT}`"),
    ] {
        assert!(said.contains(&kept), "{kept}: {said}");
    }
    for outside in [
        harness.dir.path().to_str().unwrap(),
        "/home/ada",
        "../",
        "repo",
        "secr",
        "Full output",
    ] {
        assert!(!said.contains(outside), "{outside}: {said}");
    }
}

#[test]
fn a_run_that_settled_nothing_says_why() {
    let harness = Harness::new();
    let mut session = OwnerSession::of(&harness);
    session.writes(NOTES, "one\n");
    harness.check_ends(GATE, vec![exited(127)]);
    session.runs();
    let reason = only_reason(&verified(&session));
    assert_eq!(reason["reason"], "no_verdict");
    assert_eq!(reason["why"], "could not run: exit 127");

    let another_server = OwnerSession::of(&harness);
    assert_eq!(only_reason(&verified(&another_server)), reason);
    harness
        .sql()
        .execute("DELETE FROM owner_check_run", [])
        .unwrap();
    let not_kept = only_reason(&verified(&another_server));
    assert_eq!(not_kept["reason"], "ran_on_unknown_files");
    assert_eq!(not_kept["ran"]["verdict"], "no_verdict");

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
    let passed = session.runs().job().unwrap();
    assert_eq!(listed(&verified(&session)), [1, 0, 0]);
    harness.check_ends(GATE, vec![RUNNING, RUNNING, exited(127)]);
    let later = session.restarts().job().unwrap();
    let said = verified(&session);
    let reason = only_reason(&said);
    assert_eq!(reason["reason"], "pass_set_aside");
    assert_eq!(reason["run"]["job"], json!(passed));
    assert_eq!(reason["later"]["why"], "could not run: exit 127");
    assert_eq!(reason["later"]["run"]["job"], json!(later));
    assert!(
        reason["later"]["at"].as_str() > reason["at"].as_str(),
        "{reason}"
    );
    for words in [said.in_words(), for_a_pull_request(&session)] {
        assert!(
            words.contains("the latest run on these files gave no verdict at ")
                && words.contains("could not run: exit 127"),
            "{words}"
        );
    }
}

#[test]
fn a_run_still_going_is_not_checked_yet_whoever_asks() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let mut session = OwnerSession::of(&harness);
    session.writes(NOTES, "one\n");
    let job = session.looks().job().unwrap();
    let another_server = OwnerSession::of(&harness);
    let says = |started_on: &str| {
        for asks in [&session, &another_server] {
            assert_eq!(
                only_reason(&verified(asks)),
                json!({"what": GATE, "reason": "not_heard_yet", "job": job, "started_on": started_on})
            );
        }
    };
    says("as_they_stand");
    harness
        .sql()
        .execute("DELETE FROM owner_check_run", [])
        .unwrap();
    says("unknown");
}

#[test]
fn a_unit_sessions_run_in_this_checkout_is_on_earlier_files_after_an_edit_or_an_amend() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let claim = harness.claim("fix the greeting");
    let work_tree = {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &claim).workspace().unwrap().path
    };
    let effect = open_session(
        &harness,
        &claim,
        &Ask {
            may_run: vec![run_check(GATE, GATE)],
            ..ask("fix it")
        },
    );
    let mut session = OwnerSession::of(&harness);
    session.scope.checkout.clone_from(&work_tree);
    let writes = |text: &str| std::fs::write(work_tree.join(NOTES), text).unwrap();
    let to_its_end = SignedDuration::from_mins(5);
    let on_earlier_files = |session: &OwnerSession<'_>| {
        let reason = only_reason(&verified(session));
        assert_eq!(reason["reason"], "ran_on_earlier_files");
        assert_eq!(reason["ran"]["verdict"], "passed");
        assert_eq!(reason["files_changed_since"], 1);
    };

    writes("never committed\n");
    runs_in_its_unit(&mut session, &claim, effect, to_its_end);
    assert_eq!(listed(&verified(&session)), [1, 0, 0]);
    writes("edited\n");
    on_earlier_files(&session);

    git(&work_tree, &["add", "-A"]);
    git(&work_tree, &["commit", "-q", "-m", "one"]);
    runs_in_its_unit(&mut session, &claim, effect, to_its_end);
    assert_eq!(listed(&verified(&session)), [1, 0, 0]);
    writes("amended\n");
    git(&work_tree, &["commit", "-q", "-a", "--amend", "-m", "one"]);
    on_earlier_files(&session);

    harness.check_ends(GATE, vec![RUNNING]);
    runs_in_its_unit(&mut session, &claim, effect, SignedDuration::ZERO);
    let reason = only_reason(&verified(&session));
    assert_eq!(reason["reason"], "not_heard_yet");
    assert_eq!(reason["started_on"], "as_they_stand");
    writes("edited while it runs\n");
    assert_eq!(
        only_reason(&verified(&session))["started_on"],
        "changed_since"
    );
}

#[test]
fn a_units_pass_on_files_from_elsewhere_is_told_as_that_and_never_as_no_run() {
    let harness = Harness::new();
    let mut session = OwnerSession::of(&harness);
    let base = git(&harness.root, &["rev-parse", "HEAD^{tree}"]);
    let claim = harness.claim("a unit");
    session.writes(NOTES, "never committed here\n");
    let elsewhere = tree_of(&harness);
    session.writes(NOTES, "one\n");
    let pass = |seq, said: Value| unit_judged(&harness, &claim, seq, &[GATE], &said);
    assert_eq!(only_reason(&verified(&session))["reason"], "never_ran");

    pass(0, json!({"tree": elsewhere, "verdict": "pass"}));
    let said = verified(&session);
    let reason = only_reason(&said);
    assert_eq!(reason["reason"], "ran_on_files_from_elsewhere");
    assert_eq!(reason["files_that_differ"], 1);
    let words = said.in_words();
    assert!(
        words.contains("on files of neither this checkout nor a commit behind it, 1 file differs")
            && !words.contains("never run"),
        "{words}"
    );

    pass(1, json!({"tree": base, "verdict": "pass"}));
    pass(2, json!({"tree": elsewhere, "verdict": "pass"}));
    let reason = only_reason(&verified(&session));
    assert_eq!(reason["reason"], "ran_on_earlier_files");
    assert_eq!(reason["files_changed_since"], 1);

    harness.check_ends("gate --test one", vec![exited(0)]);
    let ran_here = session.with_runner(|scope, runner, _, _| {
        let target = [String::from("--test"), String::from("one")];
        scope
            .start_job_with(
                runner,
                "gate as a job",
                &target,
                SignedDuration::ZERO,
                &mut lane::Unanswered::new(),
            )
            .unwrap()
            .job()
            .unwrap()
    });
    pass(
        3,
        json!({"tree": elsewhere, "verdict": "fail", "why": "exit 1", "job": ran_here}),
    );
    let reason = only_reason(&verified(&session));
    assert_eq!(reason["reason"], "ran_on_earlier_files");
    assert_eq!(reason["ran"]["verdict"], "failed");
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
            holds_by: None,
            seen: None,
        })])
    }
    let harness = Harness::new();
    let session = OwnerSession::of(&harness);
    session.writes(NOTES, "one\n");
    let parts = [VERIFIED_PARTS, &[looked_at as VerifiedPart]].concat();
    let said = verified_by(&session, &parts);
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
    let mut session = OwnerSession::of(&harness);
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

fn begins_with<'a>(harness: &'a Harness, files: &[(&str, &str)]) -> OwnerSession<'a> {
    let session = OwnerSession::of(harness);
    for (file, text) in files {
        writes_at(harness, file, text);
    }
    git(&harness.root, &["add", "-A"]);
    git(&harness.root, &["commit", "-q", "-m", "base"]);
    git(&harness.root, &["push", "-q", "origin", "main"]);
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
    session
}

fn writes_at(harness: &Harness, file: &str, text: &str) {
    let path = harness.root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn commits(harness: &Harness) {
    git(&harness.root, &["add", "-A"]);
    git(&harness.root, &["commit", "-q", "-m", "more"]);
}

fn loosened_in_words(session: &OwnerSession<'_>) -> Vec<String> {
    let words = verified(session).in_words();
    let (_, said) = words.split_once("\nLoosened by this change:").unwrap();
    said.lines()
        .map(|line| line.trim().trim_start_matches("- ").to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

const ADDS: &str = "#[test]\nfn adds() { assert!(sum() > 1); }\n";
const TAKES: &str = "#[test]\nfn takes() { assert!(rest() > 1); }\n";
const CART: &str = "describe('cart', () => {\n  it('adds', () => {\n    go();\n  });\n  it('drops', () => {\n    stop();\n  });\n});\n";

#[test]
fn a_skipped_test_and_an_ignored_one_are_listed_with_file_line_and_the_line_itself() {
    let harness = Harness::new();
    let session = begins_with(
        &harness,
        &[
            ("tests/a.rs", &format!("{ADDS}{TAKES}")),
            ("web/cart.test.ts", CART),
        ],
    );
    writes_at(
        &harness,
        "web/cart.test.ts",
        &CART.replace("it('drops'", "it.skip('drops'"),
    );
    commits(&harness);
    writes_at(
        &harness,
        "tests/a.rs",
        &format!("{ADDS}#[ignore = \"slow\"]\n{TAKES}"),
    );
    assert_eq!(
        loosened_in_words(&session),
        [
            "tests/a.rs:3: a test newly skipped: #[ignore = \"slow\"]",
            "web/cart.test.ts:5: a test newly skipped: it.skip('drops', () => {",
        ]
    );
    let said = serde_json::to_value(verified(&session)).unwrap();
    assert_eq!(
        said["loosened"][1],
        json!({
            "file": "web/cart.test.ts",
            "by": "test_skipped",
            "line": 5,
            "text": "it.skip('drops', () => {",
        })
    );
    assert!(
        for_a_pull_request(&session).contains(
            "**Loosened by this change**\n\n- `tests/a.rs:3`: a test newly skipped: `#[ignore = \"slow\"]`\n"
        )
    );
}

#[test]
fn a_skip_taken_from_one_test_and_put_on_another_is_listed_on_the_other() {
    const SKIP: &str = "@pytest.mark.skip\n";
    const PYTHON: &str = "@pytest.mark.asyncio\nasync def test_a():\n    assert a()\n\n\n@pytest.mark.asyncio\nasync def test_b():\n    assert b()\n";
    const GO: &str =
        "func TestA(t *testing.T) {\n\tcheck(t)\n}\n\nfunc TestB(t *testing.T) {\n\tcheck(t)\n}\n";
    let harness = Harness::new();
    let session = begins_with(
        &harness,
        &[
            ("test_a.py", &format!("{SKIP}{PYTHON}")),
            (
                "a_test.go",
                &GO.replacen("\tcheck", "\tt.Skip()\n\tcheck", 1),
            ),
        ],
    );
    let (test_a, test_b) = PYTHON.split_once("\n\n\n").unwrap();
    writes_at(
        &harness,
        "test_a.py",
        &format!("{test_a}\n\n\n{SKIP}{test_b}"),
    );
    let (go_a, go_b) = GO.split_once("\n\n").unwrap();
    writes_at(
        &harness,
        "a_test.go",
        &format!(
            "{go_a}\n\n{}",
            go_b.replace("\tcheck", "\tt.Skip()\n\tcheck")
        ),
    );
    assert_eq!(
        loosened_in_words(&session),
        [
            "a_test.go:6: a test newly skipped: t.Skip()",
            "test_a.py:6: a test newly skipped: @pytest.mark.skip",
        ]
    );

    writes_at(&harness, "test_a.py", "");
    writes_at(&harness, "test_c.py", &format!("{SKIP}{PYTHON}"));
    assert_eq!(
        loosened_in_words(&session),
        ["a_test.go:6: a test newly skipped: t.Skip()"],
        "a skipped test that only moved is not newly skipped"
    );
}

#[test]
fn of_two_skips_alike_on_one_test_the_added_one_is_listed() {
    const SKIPS_ON_OLD: &str = "@pytest.mark.skipif(old, reason='x')\ndef test_a():\n    a()\n";
    let harness = Harness::new();
    let session = begins_with(&harness, &[("test_a.py", SKIPS_ON_OLD)]);
    writes_at(
        &harness,
        "test_a.py",
        &format!("@pytest.mark.skipif(slow, reason='y')\n{SKIPS_ON_OLD}"),
    );
    assert_eq!(
        loosened_in_words(&session),
        ["test_a.py:1: a test newly skipped: @pytest.mark.skipif(slow, reason='y')"]
    );
}

#[test]
fn a_long_line_is_quoted_around_what_it_was_listed_for() {
    let harness = Harness::new();
    let session = begins_with(&harness, &[("a.py", "a()\n"), ("web/a.test.ts", "a();\n")]);
    let long = "letters, ".repeat(30);
    let outside = format!("/srv/{}/of-someone", "deep/".repeat(40));
    writes_at(
        &harness,
        "a.py",
        &format!("a('{long}')  # noqa: E501\nb('{outside}')  # type: ignore\n"),
    );
    writes_at(
        &harness,
        "web/a.test.ts",
        &format!("it.skip('{long}', a);\n"),
    );
    let said = loosened_in_words(&session);
    assert!(
        said[0].starts_with("web/a.test.ts:1: a test newly skipped: it.skip('letters")
            && said[0].ends_with('\u{2026}'),
        "{said:?}"
    );
    assert!(
        said[1].starts_with("a.py:1: a lint newly allowed: \u{2026}")
            && said[1].ends_with("letters, ')  # noqa: E501"),
        "{said:?}"
    );
    assert!(said[2].ends_with("')  # type: ignore"), "{said:?}");
    assert!(said.iter().all(|line| line.chars().count() < 220));

    let form = for_a_pull_request(&session);
    assert!(form.contains("') # noqa: E501`"), "{form}");
    assert!(
        form.contains(&format!(
            "`b('{PATH_OUTSIDE_THE_CHECKOUT}') # type: ignore`"
        )),
        "{form}"
    );
    assert!(!form.contains("of-someone"), "{form}");
}

#[test]
fn a_test_file_deleted_and_never_committed_is_listed_with_how_many_tests_it_held() {
    let harness = Harness::new();
    let session = begins_with(
        &harness,
        &[
            ("tests/a.rs", &format!("{ADDS}{TAKES}")),
            ("web/cart.test.ts", CART),
            ("spec/cart_spec.rb", "it 'adds' do go end\n"),
        ],
    );
    for file in ["tests/a.rs", "web/cart.test.ts", "spec/cart_spec.rb"] {
        std::fs::remove_file(harness.root.join(file)).unwrap();
    }
    assert_eq!(
        loosened_in_words(&session),
        [
            "tests/a.rs: test file removed, which held 2 tests",
            "web/cart.test.ts: test file removed, which held 2 tests",
            "spec/cart_spec.rb: test file removed, whose tests wf cannot count",
        ]
    );
}

#[test]
fn a_test_that_moved_to_another_file_is_not_called_removed() {
    let harness = Harness::new();
    let session = begins_with(
        &harness,
        &[
            ("tests/a.rs", &format!("{ADDS}{TAKES}")),
            ("tests/b.rs", ADDS),
            ("spec/cart_spec.rb", "it 'adds' do go end\n"),
        ],
    );
    writes_at(&harness, "tests/a.rs", ADDS);
    writes_at(&harness, "tests/c.rs", TAKES);
    std::fs::rename(
        harness.root.join("spec/cart_spec.rb"),
        harness.root.join("spec/basket_spec.rb"),
    )
    .unwrap();
    assert_eq!(loosened_in_words(&session), ["none."]);

    std::fs::remove_file(harness.root.join("tests/a.rs")).unwrap();
    writes_at(&harness, "tests/b.rs", "");
    std::fs::remove_file(harness.root.join("tests/c.rs")).unwrap();
    writes_at(&harness, "tests/d.rs", &format!("{TAKES}{ADDS}"));
    assert_eq!(
        loosened_in_words(&session),
        ["tests/b.rs: test removed: adds"]
    );

    writes_at(&harness, "tests/b.rs", ADDS);
    writes_at(&harness, "tests/d.rs", TAKES);
    assert_eq!(
        loosened_in_words(&session),
        ["tests/a.rs: test file removed, which held 2 tests, 1 of them now elsewhere"]
    );
}

#[test]
fn a_comment_that_holds_a_skip_is_quoted_so_that_a_reader_can_tell() {
    let harness = Harness::new();
    let session = begins_with(&harness, &[("web/cart.test.ts", CART)]);
    writes_at(
        &harness,
        "web/cart.test.ts",
        &format!("// never .skip( here\n{CART}"),
    );
    assert_eq!(
        loosened_in_words(&session),
        ["web/cart.test.ts:1: a test newly skipped: // never .skip( here"]
    );
}

#[test]
fn a_focused_test_an_allowed_lint_and_a_changed_check_script_are_listed_and_none_is_said_without_any()
 {
    let harness = Harness::new();
    let mut session = begins_with(
        &harness,
        &[
            ("web/cart.test.ts", CART),
            ("src/lib.rs", "fn a() {}\n"),
            ("check.sh", "test\n"),
            (".github/workflows/ci.yml", "on: push\n"),
        ],
    );
    session.scope = session
        .scope
        .clone()
        .with_checks([run_check(GATE, "./check.sh")]);
    writes_at(&harness, "src/lib.rs", "fn a() { b(); }\n");
    assert_eq!(loosened_in_words(&session), ["none."]);
    assert!(for_a_pull_request(&session).ends_with("**Loosened by this change**\n\n- none"));

    writes_at(
        &harness,
        "web/cart.test.ts",
        &CART.replace("it('adds'", "it.only('adds'"),
    );
    writes_at(&harness, "src/lib.rs", "#[allow(dead_code)]\nfn a() {}\n");
    writes_at(&harness, "check.sh", "true\n");
    writes_at(&harness, ".github/workflows/ci.yml", "on: never\n");
    assert_eq!(
        loosened_in_words(&session),
        [
            "web/cart.test.ts:2: only this is run, so other tests are newly skipped: it.only('adds', () => {",
            "src/lib.rs:1: a lint newly allowed: #[allow(dead_code)]",
            ".github/workflows/ci.yml: changed, and it decides what the checks do",
            "check.sh: changed, and it decides what the checks do",
        ]
    );
    let [_, _, last] = listed(&verified(&session));
    assert_eq!(last, 1, "what was loosened is no check of its own");

    session.scope = session
        .scope
        .clone()
        .with_deciding_files(Some(DecidingFiles::new(["src/**"]).unwrap()));
    let named = loosened_in_words(&session);
    assert_eq!(
        named[2..],
        ["src/lib.rs: changed, and it decides what the checks do"]
    );
}

#[test]
fn a_long_list_says_how_many_more_there_are() {
    let harness = Harness::new();
    let session = begins_with(&harness, &[("src/lib.rs", "fn a() {}\n")]);
    let allowed: String = (0..53).map(|n| format!("#[allow(lint_{n})]\n")).collect();
    writes_at(&harness, "src/lib.rs", &format!("{allowed}fn a() {{}}\n"));
    let said = loosened_in_words(&session);
    assert_eq!(said.len(), 51);
    assert_eq!(said[50], "and 3 more, which verified --json lists");
    assert_eq!(verified(&session).loosened.len(), 53);
}

fn session_with_checks<'a>(harness: &'a Harness, names: &[&str]) -> OwnerSession<'a> {
    let mut session = OwnerSession::of(harness);
    session.scope.may_run = names
        .iter()
        .map(|name| {
            OperatorCheck::from(run_check(name, name))
                .covers([NOTES])
                .unwrap()
        })
        .collect();
    session.writes(NOTES, "one\n");
    session
}

fn runs_the_check(session: &mut OwnerSession<'_>, name: &str) {
    let ask = RunAsk {
        check: name.to_owned(),
        wait: SignedDuration::from_mins(5),
        restart: lane::Restart::WhenFilesChanged,
    };
    session.with_runner(|scope, runner, checks, unanswered| {
        scope.run_check(runner, &ask, checks, unanswered).unwrap();
    });
}

#[test]
fn the_line_at_a_stop_names_each_of_up_to_four_checks_and_says_what_verified_says() {
    let harness = Harness::new();
    harness.check_ends("types", vec![exited(0)]);
    harness.check_ends("lints", vec![exited(1)]);
    let mut session = session_with_checks(&harness, &["types", "lints", "units", "browser"]);
    assert_eq!(
        verified(&session).at_a_stop(),
        "Checked on these files: nothing. Not checked: types (never run), lints (never run), units (never run), browser (never run)."
    );
    runs_the_check(&mut session, "types");
    runs_the_check(&mut session, "lints");
    session.writes("loose.txt", "new\n");
    harness.check_ends("units", vec![exited(0)]);
    runs_the_check(&mut session, "units");
    let told = verified(&session);
    assert_eq!(
        told.at_a_stop(),
        "Checked on these files: units. Not checked: types (last ran on earlier files), lints (last ran on earlier files), browser (never run). 1 changed file has no check."
    );
    assert!(told.in_words().contains("- browser: never run"));
    runs_the_check(&mut session, "lints");
    assert!(
        verified(&session)
            .at_a_stop()
            .contains("Checked on these files: units. Failed: lints. Not checked: types (")
    );
}

#[test]
fn with_more_than_four_checks_the_line_counts_them_and_names_only_those_that_failed_or_never_ran() {
    let harness = Harness::new();
    let mut session = session_with_checks(
        &harness,
        &["types", "lints", "units", "docs", "stale", "browser"],
    );
    for (check, code) in [
        ("types", 0),
        ("units", 0),
        ("docs", 0),
        ("lints", 1),
        ("stale", 127),
    ] {
        harness.check_ends(check, vec![exited(code)]);
        runs_the_check(&mut session, check);
    }
    assert_eq!(
        verified(&session).at_a_stop(),
        "Checked on these files: 3 of 6. Failed: 1 (lints). Not checked: 2 (never run: browser)."
    );
}

#[test]
fn an_edit_of_the_same_length_in_the_second_git_last_wrote_its_index_is_seen() {
    let harness = Harness::new();
    let root = &harness.root;
    let session = OwnerSession::of(&harness);
    let same_second = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let written_then = |file: &str| {
        std::fs::File::options()
            .write(true)
            .open(root.join(file))
            .unwrap()
            .set_modified(same_second)
            .unwrap();
    };
    git(root, &["config", "core.trustctime", "false"]);
    session.writes(NOTES, "first\n");
    written_then(NOTES);
    git(root, &["add", NOTES]);
    git(root, &["commit", "-q", "-m", "first"]);
    written_then(".git/index");
    session.writes(NOTES, "third\n");
    written_then(NOTES);
    assert_ne!(
        session.scope.files_as_they_stand().unwrap(),
        git(root, &["rev-parse", "HEAD^{tree}"])
    );
}

#[test]
fn a_run_in_which_no_test_ran_is_no_verdict_even_once_its_output_was_cut() {
    let harness = Harness::new();
    let none_ran = "test result: ok. 0 passed; 0 failed; 0 ignored\n";
    harness.check_does(GATE, move |spec| {
        std::fs::write(&spec.output, none_ran).unwrap();
        vec![exited(0)]
    });
    let mut session = OwnerSession::of(&harness);
    session.scope.may_run[0].run.must_run_tests = MustRunTests::Always;
    session.writes(NOTES, "one\n");
    let lane::OwnerCheckRun::Ended(finished) = session.runs() else {
        panic!("the check did not end");
    };
    assert!(jobs::is_cut_note(CUT_NOTE.trim_end()));
    for kept in [none_ran.to_owned(), format!("{CUT_NOTE}{none_ran}")] {
        std::fs::write(&finished.output, kept).unwrap();
        let reason = only_reason(&verified(&session));
        assert_eq!(reason["reason"], "no_verdict", "{reason}");
        assert_eq!(reason["why"], NO_TEST_RAN, "{reason}");
    }
}

#[test]
fn a_unit_sessions_run_in_which_no_test_ran_is_never_told_as_a_pass_once_its_output_is_gone() {
    let none_ran = "test result: ok. 0 passed; 0 failed; 0 ignored\n";
    let one_ran = "test result: ok. 1 passed; 0 failed; 0 ignored\n";
    for (printed, has_passed) in [(none_ran, false), (one_ran, true)] {
        let harness = Harness::new();
        harness.check_does(GATE, move |spec| {
            std::fs::write(&spec.output, printed).unwrap();
            vec![exited(0)]
        });
        let claim = harness.claim("fix the greeting");
        let work_tree = {
            let mut store = harness.store();
            let mut setup = harness.setup(&mut store, &harness.worker);
            Cx::new(&mut setup, &claim).workspace().unwrap().path
        };
        let mut check = run_check(GATE, GATE);
        check.must_run_tests = MustRunTests::Always;
        let asked = Ask {
            may_run: vec![check],
            ..ask("fix it")
        };
        let effect = open_session(&harness, &claim, &asked);
        let mut session = OwnerSession::of(&harness);
        session.scope.checkout.clone_from(&work_tree);
        session.scope.may_run[0].run.must_run_tests = MustRunTests::Always;
        session.writes(NOTES, "one\n");
        let to_its_end = SignedDuration::from_mins(5);
        runs_in_its_unit(&mut session, &claim, effect, to_its_end);
        let output = harness.os.starts()[0].output.clone();
        let says = |why: &str| {
            let said = verified(&session);
            if has_passed {
                assert_eq!(listed(&said), [1, 0, 0], "{said:?}");
            } else {
                let reason = only_reason(&said);
                assert_eq!(reason["reason"], "no_verdict", "{reason}");
                assert_eq!(reason["why"], why, "{reason}");
            }
        };
        says(NO_TEST_RAN);
        std::fs::write(&output, format!("{CUT_NOTE}{none_ran}")).unwrap();
        says(OUTPUT_GONE);
        std::fs::remove_file(&output).unwrap();
        says(OUTPUT_GONE);
    }
}

#[test]
fn a_run_nobody_heard_to_its_end_is_no_pass_once_its_output_is_gone() {
    let harness = Harness::new();
    let mut session = OwnerSession::of(&harness);
    session.scope.may_run[0].run.must_run_tests = MustRunTests::Always;
    session.writes(NOTES, "one\n");
    harness.check_ends(GATE, vec![RUNNING, RUNNING, exited(0)]);
    let job = session.looks().job().unwrap();
    let mut store = harness.store();
    let mut jobs = jobs::Jobs::new(&mut store, &*harness.os);
    let ended = (0..3).any(|_| {
        let seen = jobs.observe(job, harness.clock.now()).unwrap();
        seen.ended_at.is_some()
    });
    assert!(ended, "somebody else saw the job end");
    let output = &harness.os.starts()[0].output;
    std::fs::write(output, CUT_NOTE).unwrap();
    let mut another_server = OwnerSession::of(&harness);
    another_server.scope.may_run[0].run.must_run_tests = MustRunTests::Always;
    let reason = only_reason(&verified(&another_server));
    assert_eq!(reason["reason"], "no_verdict", "{reason}");
    assert_eq!(reason["why"], OUTPUT_GONE, "{reason}");
}
