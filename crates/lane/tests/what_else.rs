#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};

use jiff::SignedDuration;
use lane::{
    Ask, Clock, Cx, Mode, Outcome, Programs, ReviewAsk, Reviewed, Said, Stop, Submitted,
    WorkerChoice,
};
use os::Observed;
use support::{
    CLAUDE_PROJECTS, GREETING, Harness, LIMIT_TEXT_ONLY, PanicAt, SessionPlan, arg_after, ask,
    captured, exited, prompt_of, starts_of,
};
use tracker::{Tracker, Unit};

const FIRST: &str = "1. greeting.txt says hello there; the unit asks for hello, world";
const MORE: &str = "1. greeting.txt ends without a newline";
const TIME_LIMIT: SignedDuration = SignedDuration::from_mins(10);

fn review_ask() -> ReviewAsk {
    ReviewAsk {
        prompt: String::from("Review the greeting change against its unit."),
        read_first: Vec::new(),
        time_limit: TIME_LIMIT,
        worker: Some(WorkerChoice::model("opus")),
        asks_what_else: true,
        another_approach: None,
    }
}

fn both() -> String {
    format!("{FIRST}\n\n{MORE}")
}

fn running() -> Observed {
    Observed::Running {
        pid: 7,
        memory_in_use: None,
    }
}

fn work_then_review(cx: &mut Cx<'_>, review: &ReviewAsk) -> Result<Reviewed, Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it"))? else {
        panic!("not done");
    };
    cx.review(&workspace, &candidate, review)
}

fn reviewed_with(harness: &Harness, review: &ReviewAsk, turns: Vec<SessionPlan>) -> Reviewed {
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello there"));
    for turn in turns {
        harness.plan_review(turn);
    }
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    work_then_review(&mut Cx::new(&mut setup, &claim), review).unwrap()
}

fn asks_for(findings: &str) -> Reviewed {
    Reviewed::Fix {
        findings: findings.to_owned(),
    }
}

fn fixes_until_a_review_passes(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut next: Ask = ask("fix the greeting");
    for round in 1..=3 {
        let Said::Done { candidate, .. } = cx.session(&workspace, &next)? else {
            panic!("not done");
        };
        match cx.review(&workspace, &candidate, &review_ask())? {
            Reviewed::Pass { .. } => {
                return Ok(Outcome::Finished {
                    note: format!("passed in review {round}"),
                });
            }
            Reviewed::Fix { findings } => next = ask(&format!("Fix these:\n{findings}")),
            Reviewed::AnotherApproach { why } | Reviewed::NoVerdict { why } => {
                return Ok(Outcome::HandedBack { why });
            }
        }
    }
    panic!("three reviews asked for fixes")
}

#[test]
fn what_a_reviewer_adds_when_asked_reaches_the_next_session_after_one_review_round() {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add("fix the greeting", "", "unit", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan::done("hello there"));
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan_review(SessionPlan::says(Submitted::Fix, FIRST));
    harness.plan_review(SessionPlan::says(Submitted::Fix, MORE));
    harness.plan_review(SessionPlan::says(Submitted::Pass, "right"));
    let settled = lane::work(
        &mut harness.setup(&mut harness.store(), &harness.worker),
        &Programs::new().with("unit", fixes_until_a_review_passes),
        Mode::UntilEmpty,
    )
    .unwrap();
    assert!(
        matches!(&settled[0].ended, Ok(Outcome::Finished { note }) if note == "passed in review 2"),
        "{settled:?}"
    );
    let starts = starts_of(&harness, "claude");
    assert_eq!(starts.len(), 5, "the review that passed ran one turn");
    let reviewer = arg_after(&starts[1], "--session-id");
    assert!(reviewer.is_some());
    assert_eq!(arg_after(&starts[2], "--resume"), reviewer);
    for flag in ["--model", "--permission-mode", "--tools"] {
        assert_eq!(arg_after(&starts[2], flag), arg_after(&starts[1], flag));
    }
    let asked = prompt_of(&starts[2]);
    assert!(asked.contains("Nothing more is a fine answer"), "{asked}");
    assert!(asked.contains("submit --outcome fix"), "{asked}");
    assert!(!asked.contains("hello there"), "{asked}");
    for told in [&starts[3], &starts[4]] {
        let prompt = prompt_of(told);
        assert!(prompt.contains(&both()), "{prompt}");
    }
}

#[test]
fn nothing_more_leaves_the_findings_as_they_were_and_the_change_refused() {
    let harness = Harness::new();
    let turns = vec![
        SessionPlan::says(Submitted::Fix, FIRST),
        SessionPlan::finds_nothing_more(),
    ];
    let (reviewed, logged) = captured(|| reviewed_with(&harness, &review_ask(), turns));
    assert_eq!(reviewed, asks_for(FIRST));
    let ended = logged.named("review.ended");
    assert_eq!(ended.len(), 2);
    assert!(!ended[0].contains_key("what_else"), "{:?}", ended[0]);
    assert_eq!(ended[1]["what_else"], "nothing_more");
    assert_eq!(ended[1]["reviewed"], "fix");
    assert_eq!(ended[1]["session"], ended[0]["session"]);
}

#[test]
fn a_second_turn_that_gives_no_answer_leaves_the_first_findings_standing() {
    let silent = || SessionPlan::ends(vec![exited(0)]);
    let cases = [
        ("exit code 1", SessionPlan::ends(vec![exited(1)])),
        ("without submitting", silent()),
        ("ran past", SessionPlan::ends(vec![running()])),
        (
            "hit your limit",
            SessionPlan {
                output: Some(LIMIT_TEXT_ONLY.to_owned()),
                ..SessionPlan::ends(vec![exited(1)])
            },
        ),
        (
            "changed the work tree",
            SessionPlan {
                greeting: Some(String::from("hello, reviewer")),
                ..SessionPlan::says(Submitted::Fix, MORE)
            },
        ),
    ];
    for (why, second) in cases {
        let harness = Harness::new();
        harness.os.on_stop(|_| Some(Observed::Absent));
        let turns = vec![SessionPlan::says(Submitted::Fix, FIRST), second];
        let (reviewed, logged) = captured(|| reviewed_with(&harness, &review_ask(), turns));
        assert_eq!(reviewed, asks_for(FIRST), "{why}");
        let ended = logged.named("review.ended");
        assert_eq!(ended[1]["what_else"], "no_answer", "{why}");
        assert!(ended[1]["why_no_answer"].contains(why), "{:?}", ended[1]);
        let tree = &starts_of(&harness, "claude")[0].dir;
        assert_eq!(support::git(tree, &["status", "--porcelain"]), "", "{why}");
        assert_eq!(
            std::fs::read_to_string(tree.join(GREETING)).unwrap(),
            "hello there"
        );
    }
}

#[test]
fn the_second_turn_gets_only_what_the_first_left_of_the_reviews_time_limit() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    let minutes = |n: usize| vec![running(); n];
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello there"));
    harness.plan_review(SessionPlan {
        submits: vec![(Submitted::Fix, FIRST.to_owned())],
        ..SessionPlan::ends([minutes(7), vec![exited(0)]].concat())
    });
    harness.plan_review(SessionPlan::ends(minutes(1)));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    setup.settings.submit_grace = TIME_LIMIT;
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it")).unwrap() else {
        panic!("not done");
    };
    let began = harness.clock.now();
    let reviewed = cx.review(&workspace, &candidate, &review_ask()).unwrap();
    assert_eq!(reviewed, asks_for(FIRST));
    assert_eq!(starts_of(&harness, "claude").len(), 3);
    let took = harness.clock.now().duration_since(began);
    assert!(
        took > TIME_LIMIT - SignedDuration::from_mins(1)
            && took <= TIME_LIMIT + SignedDuration::from_mins(3),
        "both turns took {took:#}"
    );
}

#[test]
fn a_reviewer_whose_session_is_gone_is_not_asked_and_its_findings_stand() {
    let harness = Harness::new();
    let projects = harness.dir.path().join(CLAUDE_PROJECTS);
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello there"));
    harness.plan_review(SessionPlan {
        submits: vec![(Submitted::Fix, FIRST.to_owned())],
        ..SessionPlan::ends(vec![running(), exited(0)])
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    harness.clock.on_sleep(move |_| {
        let _ = std::fs::remove_dir_all(&projects);
    });
    let (reviewed, logged) =
        captured(|| work_then_review(&mut Cx::new(&mut setup, &claim), &review_ask()).unwrap());
    assert_eq!(reviewed, asks_for(FIRST));
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    let ended = logged.named("review.ended");
    assert!(ended[1]["why_no_answer"].contains("is gone"), "{ended:?}");
    assert!(!ended[1].contains_key("job"), "{ended:?}");
}

#[test]
fn a_review_that_passes_or_whose_ask_does_not_set_it_runs_one_turn() {
    let unset = ReviewAsk {
        asks_what_else: false,
        another_approach: None,
        ..review_ask()
    };
    let passed = Reviewed::Pass {
        report: String::from("right"),
    };
    for (review, turn, expected) in [
        (
            review_ask(),
            SessionPlan::says(Submitted::Pass, "right"),
            passed,
        ),
        (
            unset,
            SessionPlan::says(Submitted::Fix, FIRST),
            asks_for(FIRST),
        ),
    ] {
        let harness = Harness::new();
        assert_eq!(reviewed_with(&harness, &review, vec![turn]), expected);
        assert_eq!(starts_of(&harness, "claude").len(), 2);
    }
}

#[test]
fn a_named_codex_reviewer_is_asked_in_its_own_conversation() {
    const NATIVE: &str = "00000000-0000-7000-8000-000000000002";
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let sessions = harness.dir.path().join("sessions");
    let mut codex = lane::Codex::new("test");
    codex.sessions = Some(sessions.clone());
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
    setup
        .named_workers
        .insert("reader".into(), std::sync::Arc::new(codex));
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap().path;
    let history = sessions.join("2026/01/01");
    std::fs::create_dir_all(&history).unwrap();
    std::fs::write(
        history.join(format!("rollout-{NATIVE}.jsonl")),
        serde_json::json!({"type":"session_meta","payload":{"id":NATIVE,"cwd":tree}}).to_string(),
    )
    .unwrap();
    harness.plan(SessionPlan::done("hello there"));
    harness.plan_review(SessionPlan {
        output: Some(serde_json::json!({"type":"thread.started","thread_id":NATIVE}).to_string()),
        ..SessionPlan::says(Submitted::Fix, FIRST)
    });
    harness.plan_review(SessionPlan::says(Submitted::Fix, MORE));
    let review = ReviewAsk {
        worker: Some(WorkerChoice::named("reader")),
        ..review_ask()
    };
    let mut cx = Cx::new(&mut setup, &claim);
    let reviewed = work_then_review(&mut cx, &review).unwrap();
    assert_eq!(reviewed, asks_for(&both()));
    let starts = starts_of(&harness, "codex");
    assert_eq!(starts.len(), 2);
    assert_eq!(arg_after(&starts[1], "resume"), Some(NATIVE));
    assert_eq!(arg_after(&starts[1], "--sandbox"), Some("read-only"));
}

#[test]
fn a_second_turn_uses_up_none_of_the_units_sessions() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello there"));
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan_review(SessionPlan::says(Submitted::Fix, FIRST));
    harness.plan_review(SessionPlan::says(Submitted::Fix, MORE));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_sessions = Some(2);
    let mut cx = Cx::new(&mut setup, &claim);
    let reviewed = work_then_review(&mut cx, &review_ask()).unwrap();
    assert_eq!(reviewed, asks_for(&both()));
    setup.settings.max_sessions = Some(3);
    let mut cx = Cx::new(&mut setup, &claim);
    work_then_review(&mut cx, &review_ask()).unwrap();
    let workspace = cx.workspace().unwrap();
    let again = cx.session(&workspace, &ask("fix it again")).unwrap();
    assert!(matches!(again, Said::Done { .. }), "{again:?}");
}

#[test]
fn each_answer_counts_once_among_the_fixes_reviewers_asked_for() {
    for (second, expected) in [
        (
            SessionPlan::says(Submitted::Fix, MORE),
            vec![(FIRST, false), (MORE, true)],
        ),
        (SessionPlan::finds_nothing_more(), vec![(FIRST, false)]),
        (SessionPlan::ends(vec![exited(1)]), vec![(FIRST, false)]),
    ] {
        let harness = Harness::new();
        let turns = vec![SessionPlan::says(Submitted::Fix, FIRST), second];
        reviewed_with(&harness, &review_ask(), turns);
        let asked = lane::fixes_asked(&harness.sql()).unwrap();
        let asked: Vec<(&str, bool)> = asked
            .iter()
            .map(|fix| (fix.findings.as_str(), fix.when_asked_what_else))
            .collect();
        assert_eq!(asked, expected);
    }
}

fn two_turns() -> Harness {
    let harness = Harness::new();
    harness.plan(SessionPlan::done("hello there"));
    harness.plan_review(SessionPlan::says(Submitted::Fix, FIRST));
    harness.plan_review(SessionPlan::says(Submitted::Fix, MORE));
    harness
}

#[test]
fn a_crash_anywhere_in_either_turn_still_gives_both_answers_from_two_turns() {
    support::quiet_crashes();
    let run = |harness: &Harness, claim: &tracker::Claim, at: Option<u32>| {
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let ran = catch_unwind(AssertUnwindSafe(|| {
            let mut store = harness.store();
            let mut setup = harness.setup_on(&mut store, &harness.worker, &clock);
            work_then_review(&mut Cx::new(&mut setup, claim), &review_ask()).unwrap()
        }));
        (ran, clock.calls.load(Ordering::SeqCst))
    };
    let counted = {
        let harness = two_turns();
        let claim = harness.claim("fix the greeting");
        run(&harness, &claim, None).1
    };
    for k in 0..counted {
        let harness = two_turns();
        let claim = harness.claim("fix the greeting");
        assert!(
            run(&harness, &claim, Some(k)).0.is_err(),
            "clock read {k} of {counted} did not crash"
        );
        let (replayed, _) = run(&harness, &claim, None);
        assert_eq!(replayed.unwrap(), asks_for(&both()), "clock read {k}");
        assert_eq!(starts_of(&harness, "claude").len(), 3, "clock read {k}");
    }
}
