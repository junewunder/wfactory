#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use jiff::SignedDuration;
use lane::{
    Check, Cx, GATHER_NAME_RULE, Outcome, ReviewAsk, Said, Settle, Stop, Submitted, Verdict,
};
use machines::unit::State;
use support::{GREETING, Harness, Reading, Readings, SessionPlan, ask, captured, exited};
use tracker::Unit;

const SEEN: &str = "seen.txt";
const INPUTS: &str = ".wf-gathered/inputs.md";
const ISSUE: &str = ".wf-gathered/issue.json";

fn copies_what_it_was_given() -> SessionPlan {
    SessionPlan {
        copies: vec![(INPUTS.to_owned(), SEEN.to_owned())],
        submits: vec![(lane::Submitted::Done, String::from("copied"))],
        then: vec![exited(0)],
        ..SessionPlan::default()
    }
}

fn greeting_as_found(workspace: &lane::Workspace) -> Result<String, std::io::Error> {
    let greeting = std::fs::read_to_string(workspace.path.join(GREETING))?;
    Ok(format!("the greeting reads: {greeting}\n"))
}

#[test]
fn a_missing_personal_setting_is_reported_even_when_it_has_a_default() {
    let harness = Harness::new();
    let claim = harness.claim("read settings");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let cx = Cx::new(&mut setup, &claim);
    let setting = lane::Personal {
        name: "copies",
        default: 1u8,
        help: "How many copies to print.",
    };
    let Err(Stop::GatherFailed { name, why, .. }) = cx.personal(setting) else {
        panic!("report a missing personal variable instead of silently using the default");
    };
    assert_eq!(name, setting.variable());
    assert!(
        why.contains("Factory::personal") && why.contains(&name),
        "{why}"
    );
}

#[test]
fn the_session_is_told_the_gathered_path_and_reads_the_gathered_content_there() {
    let harness = Harness::new();
    let claim = harness.claim("copy the inputs");
    harness.plan(copies_what_it_was_given());
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let (gathered, capture) = captured(|| cx.gather(&workspace, "inputs.md", greeting_as_found));
    let gathered = gathered.unwrap();
    assert_eq!(gathered.relative_path().to_str(), Some(INPUTS));
    assert_eq!(gathered.bytes(), "the greeting reads: hello\n".len());
    let logged = capture.named("gather.ended");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0]["gathered"], "inputs.md");
    assert_eq!(logged[0]["bytes"], gathered.bytes().to_string());
    assert_eq!(logged[0]["unit"], "1");
    assert_eq!(logged[0]["attempt"], "1");
    assert_eq!(
        support::git(&workspace.path, &["status", "--porcelain"]),
        "",
        "the gathered files leave the work tree clean"
    );
    let mut asked = ask("Copy the inputs to seen.txt.");
    asked.read_first = vec![gathered];
    let Said::Done { candidate, .. } = cx.session(&workspace, &asked).unwrap() else {
        panic!("the session did not finish");
    };
    let prompt = std::fs::read_to_string(
        harness
            .state_dir
            .join(lane::PROMPTS_DIR)
            .join("t1.a1.s2.txt"),
    )
    .unwrap();
    assert!(
        prompt.starts_with(&format!(
            "Copy the inputs to seen.txt.\n\nRead these first: the harness gathered them for this unit before the session started.\n- `{INPUTS}` (26 bytes)\n\n---\n"
        )),
        "{prompt}"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:{SEEN}", candidate.commit())]
        ),
        "the greeting reads: hello"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["diff", "--name-only", &workspace.base, candidate.commit()]
        ),
        SEEN,
        "the candidate holds only what the session made, nothing gathered"
    );
    let gate = [Check::may_change([SEEN]).unwrap()];
    assert!(
        matches!(
            cx.check(&workspace, &candidate, &gate).unwrap(),
            Verdict::Pass(_)
        ),
        "may-change does not see the gathered files"
    );
}

#[test]
fn a_replay_returns_the_recorded_content_and_never_gathers_again() {
    let harness = Harness::new();
    let claim = harness.claim("copy the inputs");
    let gathers = Cell::new(0);
    let gather = |workspace: &lane::Workspace| {
        gathers.set(gathers.get() + 1);
        greeting_as_found(workspace)
    };
    let mut store = harness.store();
    let first = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        cx.gather(&workspace, "inputs.md", gather).unwrap()
    };
    let tree = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    std::fs::write(tree.join(GREETING), "the source changed").unwrap();
    std::fs::remove_dir_all(tree.join(".wf-gathered")).unwrap();
    let replayed = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        cx.gather(&workspace, "inputs.md", gather).unwrap()
    };
    assert_eq!(gathers.get(), 1);
    assert_eq!(replayed, first);
    assert_eq!(
        std::fs::read_to_string(tree.join(INPUTS)).unwrap(),
        "the greeting reads: hello\n",
        "the replay writes the recorded content back, not the changed source"
    );
}

fn gathers_from_nowhere(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let gathered = cx.gather(&workspace, "inputs.md", |workspace| {
        std::fs::read_to_string(workspace.path.join("reference.json"))
            .map_err(|error| format!("reference.json: {error}"))
    })?;
    let mut asked = ask("never asked");
    asked.read_first = vec![gathered];
    cx.session(&workspace, &asked)?;
    Ok(Outcome::HandedBack {
        why: String::from("unreachable"),
    })
}

#[test]
fn a_failed_gather_stops_the_program_before_any_session_and_the_owner_hears_why() {
    let harness = Harness::new();
    let claim = harness.claim("copy the inputs");
    let mut store = harness.store();
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            gathers_from_nowhere,
            &claim,
        )
    });
    let Err(Stop::GatherFailed {
        name,
        why,
        cause: tracker::Cause::Named(cause),
    }) = &settled.ended
    else {
        panic!("{settled:?}");
    };
    assert_eq!(name, "inputs.md");
    assert_eq!(cause, "gathering failed");
    assert!(why.starts_with("reference.json: "), "{why}");
    assert!(
        matches!(&settled.settle, Settle::Escalate { reason } if reason.starts_with("gathering inputs.md failed: reference.json: ")),
        "{:?}",
        settled.settle
    );
    assert_eq!(settled.outcome_name(), "gather_failed");
    assert_eq!(harness.unit(&claim).state, State::Stuck);
    assert!(harness.os.starts().is_empty(), "no session was started");
    assert_eq!(capture.named("gather.failed").len(), 1);
    let recorded: String = harness
        .sql()
        .query_row(
            "SELECT result FROM effect WHERE kind = 'gather'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(recorded.contains(r#""gathered":"failed""#), "{recorded}");
}

#[test]
fn a_name_that_is_not_one_plain_file_name_is_refused_before_any_step() {
    let harness = Harness::new();
    let claim = harness.claim("copy the inputs");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    for name in ["../escape.md", ".gitignore", ""] {
        let refused = cx.gather(&workspace, name, |_| Ok::<_, String>(String::from("x")));
        assert!(
            matches!(&refused, Err(Stop::GatherFailed { why, .. }) if why == GATHER_NAME_RULE),
            "{name}: {refused:?}"
        );
    }
    assert_eq!(support::effects(&harness).len(), 1);
}

#[derive(Default)]
struct IssueSource {
    now: String,
    fetched: Vec<String>,
}

thread_local! {
    static ISSUE_SOURCE: RefCell<IssueSource> = RefCell::default();
}

fn issue_becomes(issue: &str) {
    ISSUE_SOURCE.with_borrow_mut(|source| source.now = issue.to_owned());
}

fn fetches() -> Vec<String> {
    ISSUE_SOURCE.with_borrow(|source| source.fetched.clone())
}

fn gather_issue(cx: &mut Cx<'_>, workspace: &lane::Workspace) -> Result<lane::Gathered, Stop> {
    cx.gather(workspace, "issue.json", |_| {
        ISSUE_SOURCE.with_borrow_mut(|source| {
            source.fetched.push(source.now.clone());
            Ok::<_, String>(source.now.clone())
        })
    })
}

fn works_from_the_issue_and_hands_back_its_diff(
    cx: &mut Cx<'_>,
    _unit: &Unit,
) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut asked = ask("Write the greeting the issue settles on.");
    asked.read_first = vec![gather_issue(cx, &workspace)?];
    let Said::Done { candidate, .. } = cx.session(&workspace, &asked)? else {
        panic!("the session did not finish");
    };
    Ok(Outcome::HandedBack {
        why: format!("{}..{}", workspace.base, candidate.commit()),
    })
}

fn issue_with_an_unresolved_choice() -> serde_json::Value {
    serde_json::json!({
        "number": 7,
        "title": "Choose the greeting",
        "body": "Greet the world or greet the reader? Not settled yet.",
        "comments": [],
        "blockedBy": [{ "number": 6, "state": "OPEN" }],
    })
}

fn same_issue_with_a_scope_comment_and_its_blocker_closed() -> serde_json::Value {
    let mut issue = issue_with_an_unresolved_choice();
    issue["comments"] = serde_json::json!([{ "body": "Scope: greet the reader only." }]);
    issue["blockedBy"][0]["state"] = "CLOSED".into();
    issue
}

fn gathers_recorded(harness: &Harness) -> Vec<(u32, String)> {
    harness
        .sql()
        .prepare("SELECT attempt, result FROM effect WHERE kind = 'gather' ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(|row| {
            let (attempt, result): (u32, String) = row.unwrap();
            let record: serde_json::Value = serde_json::from_str(&result).unwrap();
            (attempt, record["content"].as_str().unwrap().to_owned())
        })
        .collect()
}

fn reads_the_issue_then_greets(greeting: &str, readings: &Readings) -> SessionPlan {
    SessionPlan {
        reads_what_its_prompt_names: Some(Readings::clone(readings)),
        ..SessionPlan::done(greeting)
    }
}

fn files_in_the_diff_of(harness: &Harness, claim: &tracker::Claim) -> String {
    let settled = lane::run(
        &mut harness.setup(&mut harness.store(), &harness.worker),
        works_from_the_issue_and_hands_back_its_diff,
        claim,
    );
    let Ok(Outcome::HandedBack { why: range }) = &settled.ended else {
        panic!("{settled:?}");
    };
    support::git(&harness.root, &["diff", "--name-only", range])
}

#[test]
fn each_attempts_session_reads_the_issue_as_that_attempt_first_gathered_it() {
    let unresolved = issue_with_an_unresolved_choice().to_string();
    let answered = same_issue_with_a_scope_comment_and_its_blocker_closed().to_string();
    let harness = Harness::new();
    let readings = Readings::default();
    let reading = |attempt, content: &str| Reading {
        unit: 1,
        attempt,
        path: ISSUE.to_owned(),
        content: content.to_owned(),
    };

    let first = harness.claim("choose the greeting");
    issue_becomes(&unresolved);
    {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &first);
        let workspace = cx.workspace().unwrap();
        gather_issue(&mut cx, &workspace).unwrap();
    }
    let tree = lane::work_tree(&harness.state_dir, first.unit.id, first.attempt);
    std::fs::remove_dir_all(lane::gathered_dir(&tree)).unwrap();
    issue_becomes(&answered);

    harness.plan(reads_the_issue_then_greets("hello, someone", &readings));
    let first_diff = files_in_the_diff_of(&harness, &first);
    assert_eq!(
        *readings.lock().unwrap(),
        [reading(1, &unresolved)],
        "after a replay the first attempt's session reads the issue as first gathered"
    );
    assert_eq!(
        fetches(),
        [unresolved.as_str()],
        "the replay fetches nothing"
    );

    let second = harness.claim_next("lane");
    assert_eq!((second.unit.id, second.attempt), (first.unit.id, 2));
    harness.plan(reads_the_issue_then_greets("hello, reader", &readings));
    let second_diff = files_in_the_diff_of(&harness, &second);
    assert_eq!(
        *readings.lock().unwrap(),
        [reading(1, &unresolved), reading(2, &answered)],
        "the second attempt's session reads the scope comment and the closed blocker"
    );
    assert_eq!(
        fetches(),
        [unresolved.as_str(), answered.as_str()],
        "the second attempt fetches the changed issue once"
    );
    assert_eq!(
        gathers_recorded(&harness),
        [(1, unresolved), (2, answered)],
        "the second attempt leaves the first attempt's record as it was"
    );
    assert_eq!(
        [first_diff.as_str(), second_diff.as_str()],
        [GREETING, GREETING],
        "neither submitted diff holds a gathered input"
    );
}

const FIXES: &str = "fixes.txt";

fn asks_for_two_fixes(cx: &mut Cx<'_>, gathers: &Arc<AtomicUsize>) -> lane::Workspace {
    let counted = gathers.clone();
    cx.gather_after_fixes(2, FIXES, move |rounds, _| {
        counted.fetch_add(1, Ordering::SeqCst);
        let told = rounds.iter().map(|round| {
            assert_eq!(round.commit.len(), 40);
            format!("{}: {}\n", round.attempt, round.findings)
        });
        Ok(told.collect())
    });
    let workspace = cx.workspace().unwrap();
    for _ in 0..2 {
        let Said::Done { candidate, .. } = cx.session(&workspace, &ask("greet")).unwrap() else {
            panic!("not done");
        };
        let review = ReviewAsk {
            prompt: String::from("Review the greeting."),
            read_first: Vec::new(),
            time_limit: SignedDuration::from_mins(10),
            worker: None,
            asks_what_else: true,
            another_approach: None,
        };
        cx.review(&workspace, &candidate, &review).unwrap();
        assert!(!workspace.path.join(".wf-gathered").join(FIXES).exists());
    }
    cx.session(&workspace, &ask("greet once more")).unwrap();
    workspace
}

#[test]
fn every_fix_asked_for_is_gathered_once_with_what_was_added_to_it_and_a_replay_restores_it() {
    let harness = Harness::new();
    let claim = harness.claim("greet");
    for greeting in ["one", "two", "three"] {
        harness.plan(SessionPlan::done(greeting));
    }
    for (outcome, report) in [
        (Submitted::Fix, "too short"),
        (Submitted::Fix, "too quiet"),
        (Submitted::Fix, "too late"),
        (Submitted::Pass, "nothing more"),
    ] {
        harness.plan_review(SessionPlan::says(outcome, report));
    }
    let gathers = Arc::default();
    let mut store = harness.store();
    let mut run = || {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let tree = asks_for_two_fixes(&mut Cx::new(&mut setup, &claim), &gathers);
        let file = tree.path.join(".wf-gathered").join(FIXES);
        let read = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(file).unwrap();
        read
    };
    let first = run();
    assert_eq!(first, "1: too short\n\ntoo quiet\n1: too late\n");
    assert_eq!(run(), first);
    assert_eq!(gathers.load(Ordering::SeqCst), 1);
}
