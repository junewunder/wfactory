#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};

use jiff::SignedDuration;
use lane::{
    Ask, Clock, Cx, Error, Mode, NOT_AT_THE_CANDIDATE, Outcome, Programs, ReviewAsk, Reviewed,
    Said, SessionRef, Stop, Submitted, Verdict, WorkerChoice,
};
use machines::unit::State;
use os::JobSpec;
use support::{
    CLAUDE_PROJECTS, GREETING, Harness, PanicAt, SessionPlan, arg_after, ask, captured,
    greeting_checks, outcome_of, outcome_of_land, prompt_of, starts_of,
};
use tracker::{Tracker, Unit};

const FINDINGS: &str = "greeting.txt says hello there; the unit asks for hello, world";

fn review_ask() -> ReviewAsk {
    ReviewAsk {
        prompt: String::from("Review the greeting change against its unit."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: Some(WorkerChoice::model("opus")),
        asks_what_else: false,
        another_approach: None,
    }
}

fn fix_after_review(findings: &str, session: SessionRef) -> Ask {
    Ask {
        continues: Some(session),
        ..ask(&format!("The review asks for fixes:\n{findings}"))
    }
}

fn work_review_and_land(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut said = cx.session(&workspace, &ask(&unit.body))?;
    for _ in 0..3 {
        let (candidate, session) = match outcome_of(said) {
            Ok(outcome) => return Ok(outcome),
            Err(Said::Done {
                candidate, session, ..
            }) => (candidate, session),
            Err(other) => unreachable!("{other:?}"),
        };
        match cx.review(&workspace, &candidate, &review_ask())? {
            Reviewed::Pass { .. } => {
                return match cx.check(&workspace, &candidate, &greeting_checks())? {
                    Verdict::Pass(checked) => {
                        Ok(outcome_of_land(cx.land(&workspace, checked, &[])?))
                    }
                    other => Ok(Outcome::HandedBack {
                        why: format!("{other:?}"),
                    }),
                };
            }
            Reviewed::Fix { findings } => {
                said = cx.session(&workspace, &fix_after_review(&findings, session))?;
            }
            Reviewed::AnotherApproach { why } | Reviewed::NoVerdict { why } => {
                return Ok(Outcome::HandedBack { why });
            }
        }
    }
    Ok(Outcome::Needs {
        question: String::from("three reviews asked for fixes"),
    })
}

fn add(harness: &Harness) {
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
}

fn work(harness: &Harness) -> Vec<lane::Settled> {
    let mut store = harness.store();
    lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("unit", work_review_and_land),
        Mode::UntilEmpty,
    )
    .unwrap()
}

fn claude_starts(harness: &Harness) -> Vec<JobSpec> {
    starts_of(harness, "claude")
}

#[test]
fn a_reviews_findings_reach_the_same_session_continued_and_the_unit_lands() {
    let harness = Harness::new();
    add(&harness);
    harness.plan(SessionPlan::done("hello there"));
    harness.plan(SessionPlan::says(Submitted::Fix, FINDINGS));
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the greeting is right"));
    let settled = work(&harness);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    let starts = claude_starts(&harness);
    assert_eq!(starts.len(), 4);
    let first = arg_after(&starts[0], "--session-id").unwrap();
    assert_eq!(arg_after(&starts[2], "--resume"), Some(first));
    assert_eq!(arg_after(&starts[2], "--session-id"), None);
    let fixing = prompt_of(&starts[2]);
    assert!(fixing.contains(FINDINGS), "{fixing}");
    let reviewing = prompt_of(&starts[1]);
    assert!(reviewing.contains("\n+hello there"), "{reviewing}");
    assert!(reviewing.contains("\n-hello\n"), "{reviewing}");
    assert!(reviewing.contains("--outcome pass"), "{reviewing}");
    assert!(!reviewing.contains("--outcome done"), "{reviewing}");
    let second_review = prompt_of(&starts[3]);
    assert!(second_review.contains("+hello, world"), "{second_review}");
    assert!(second_review.contains(FINDINGS), "{second_review}");
}

#[test]
fn a_reviewer_runs_read_only_on_its_own_model_with_no_mcp_server_but_the_harness() {
    let harness = Harness::new();
    add(&harness);
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::says(Submitted::Pass, "right"));
    work(&harness);
    let starts = claude_starts(&harness);
    let reviewer = &starts[1].command;
    assert_eq!(arg_after(&starts[1], "--model"), Some("opus"));
    assert_eq!(arg_after(&starts[1], "--permission-mode"), Some("dontAsk"));
    assert_eq!(
        arg_after(&starts[1], "--tools"),
        Some("Read,Glob,Grep,Bash")
    );
    assert!(
        reviewer.contains(&String::from("--strict-mcp-config")),
        "{reviewer:?}"
    );
    for writer in ["Edit", "Write", "Bash(cargo test)"] {
        assert!(
            !reviewer.contains(&String::from(writer)),
            "{writer}: {reviewer:?}"
        );
    }
    assert!(
        reviewer.contains(&String::from("Bash(/opt/wf/bin/wf submit:*)")),
        "{reviewer:?}"
    );
    assert_eq!(arg_after(&starts[0], "--model"), Some("haiku"));
    assert_eq!(
        arg_after(&starts[0], "--permission-mode"),
        Some("acceptEdits")
    );
}

#[test]
fn a_review_pass_stands_with_untracked_finder_files_before_and_during_review() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        writes: vec![(".DS_Store".into(), "view".into())],
        ..SessionPlan::done("hello, world")
    });
    harness.plan(SessionPlan {
        writes: vec![("folder/._name".into(), "sidecar".into())],
        ..SessionPlan::says(Submitted::Pass, "right")
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    support::git(
        &workspace.path,
        &["config", "core.excludesFile", "/dev/null"],
    );
    let candidate = done_with(&mut cx, &workspace);
    assert_eq!(
        support::git(&workspace.path, &["status", "--porcelain"]),
        "?? .DS_Store"
    );
    let reviewed = cx.review(&workspace, &candidate, &review_ask()).unwrap();
    assert_eq!(
        reviewed,
        Reviewed::Pass {
            report: "right".into()
        }
    );
    assert!(workspace.path.join(".DS_Store").exists());
    assert!(workspace.path.join("folder/._name").exists());
}

#[test]
fn a_reviewers_write_is_refused_undone_and_gives_no_verdict() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan {
        writes: vec![(String::from("notes.txt"), String::from("I fixed it myself"))],
        greeting: Some(String::from("hello, reviewer")),
        ..SessionPlan::says(Submitted::Pass, "fixed it for you")
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it")).unwrap() else {
        panic!("not done");
    };
    let reviewed = cx.review(&workspace, &candidate, &review_ask()).unwrap();
    let Reviewed::NoVerdict { why } = reviewed else {
        panic!("{reviewed:?}");
    };
    assert!(why.contains("changed the work tree"), "{why}");
    assert!(why.contains("notes.txt"), "{why}");
    assert_eq!(
        support::git(&workspace.path, &["status", "--porcelain"]),
        ""
    );
    assert_eq!(
        support::git(&workspace.path, &["rev-parse", "HEAD"]),
        candidate.commit()
    );
    assert_eq!(
        std::fs::read_to_string(workspace.path.join(GREETING)).unwrap(),
        "hello, world"
    );
}

#[test]
fn a_review_of_a_tree_that_moved_off_its_candidate_starts_no_reviewer() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it")).unwrap() else {
        panic!("not done");
    };
    std::fs::write(workspace.path.join(GREETING), "edited after").unwrap();
    let reviewed = cx.review(&workspace, &candidate, &review_ask()).unwrap();
    assert_eq!(
        reviewed,
        Reviewed::NoVerdict {
            why: String::from(NOT_AT_THE_CANDIDATE)
        }
    );
    assert_eq!(claude_starts(&harness).len(), 1);
}

#[test]
fn a_sessions_tools_know_it_by_the_id_the_program_hears_even_when_it_is_continued() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let scoped = support::Scoped::default();
    for _ in 0..3 {
        harness.plan(SessionPlan {
            scoped: Some(scoped.clone()),
            ..SessionPlan::done("hello")
        });
    }
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let mut works = |ask: &Ask| {
        let said = cx.session(&workspace, ask).unwrap();
        said.session().unwrap().clone()
    };
    let first = works(&ask("fix it"));
    let continued = works(&fix_after_review(FINDINGS, first.clone()));
    let cold = works(&ask("fix it again"));
    assert_eq!(continued.id(), first.id());
    assert_ne!(cold.id(), first.id());
    let known: Vec<String> = scoped
        .lock()
        .unwrap()
        .iter()
        .map(|scope| scope.as_ref().unwrap().session.clone())
        .collect();
    assert_eq!(known, [first.id(), continued.id(), cold.id()]);
}

#[test]
fn a_session_whose_transcript_is_gone_starts_fresh_and_the_log_says_so() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello"));
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let said = cx.session(&workspace, &ask("fix it")).unwrap();
    let earlier = said.session().unwrap().clone();
    std::fs::remove_dir_all(harness.dir.path().join(CLAUDE_PROJECTS)).unwrap();
    let (said, logged) = captured(|| {
        cx.session(&workspace, &fix_after_review(FINDINGS, earlier.clone()))
            .unwrap()
    });
    let starts = claude_starts(&harness);
    assert_eq!(arg_after(&starts[1], "--resume"), None);
    let fresh = arg_after(&starts[1], "--session-id").unwrap();
    assert_ne!(fresh, earlier.id());
    assert_eq!(said.session().unwrap().id(), fresh);
    let fresh_instead = logged.named("session.fresh_instead");
    assert_eq!(fresh_instead.len(), 1, "{fresh_instead:?}");
    assert_eq!(fresh_instead[0]["continues"], earlier.id());
    assert!(
        fresh_instead[0]["why"].contains("is gone"),
        "{fresh_instead:?}"
    );
}

#[test]
fn a_continued_sessions_said_names_the_session_it_continued() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello"));
    harness.plan(SessionPlan::says(Submitted::HandsBack, "later"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let said = cx.session(&workspace, &ask("fix it")).unwrap();
    let earlier = said.session().unwrap().clone();
    let again = cx
        .session(&workspace, &fix_after_review(FINDINGS, earlier.clone()))
        .unwrap();
    assert_eq!(again.session(), Some(&earlier));
}

#[test]
fn a_review_takes_only_pass_or_fix_and_a_session_never_takes_them() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let conn = harness.sql();
    for (seq, kind) in [(1, "review"), (2, "session")] {
        conn.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, '{}', 0)",
            rusqlite::params![claim.unit.id.0, claim.attempt, seq, kind],
        )
        .unwrap();
    }
    let submit = |effect: i64, outcome: Submitted| {
        lane::submit(
            &mut harness.store(),
            claim.unit.id,
            claim.attempt,
            effect,
            outcome,
            "report",
            harness.clock.now(),
        )
    };
    let refused = submit(1, Submitted::Done).unwrap_err();
    assert!(
        matches!(refused, Error::NotThisStepsOutcome { .. }),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "done is not how a review ends: submit one of pass or fix"
    );
    assert_eq!(
        submit(2, Submitted::Fix).unwrap_err().to_string(),
        "fix is not how a session ends: submit one of done, cant, needs, hands_back or waits"
    );
    assert_eq!(
        submit(1, Submitted::AnotherApproach)
            .unwrap_err()
            .to_string(),
        "another_approach is not how a review ends: submit one of pass or fix"
    );
    submit(1, Submitted::Fix).unwrap();
    submit(2, Submitted::Done).unwrap();
    let unit = Tracker::new(&mut harness.store())
        .show(claim.unit.id)
        .unwrap()
        .0;
    assert_eq!(unit.state, State::Claimed);
}

fn crash_sweep(
    plans: fn(&Harness),
    steps: fn(&Harness, &mut Cx<'_>) -> Result<(), Stop>,
    after: fn(&Harness, &mut Cx<'_>) -> Result<(), String>,
) {
    support::quiet_crashes();
    let counted = {
        let harness = Harness::new();
        let claim = harness.claim("fix the greeting");
        plans(&harness);
        let counting = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at: None,
        };
        let mut store = harness.store();
        let mut setup = harness.setup_on(&mut store, &harness.worker, &counting);
        register_codex(&harness, &mut setup);
        let mut cx = Cx::new(&mut setup, &claim);
        steps(&harness, &mut cx).unwrap();
        counting.calls.load(Ordering::SeqCst)
    };
    let mut failures = Vec::new();
    for k in 0..counted {
        let harness = Harness::new();
        let claim = harness.claim("fix the greeting");
        plans(&harness);
        let crashing = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at: Some(k),
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            let mut store = harness.store();
            let mut setup = harness.setup_on(&mut store, &harness.worker, &crashing);
            register_codex(&harness, &mut setup);
            let mut cx = Cx::new(&mut setup, &claim);
            steps(&harness, &mut cx)
        }));
        assert!(
            crashed.is_err(),
            "clock read {k} of {counted} did not crash"
        );
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        register_codex(&harness, &mut setup);
        let mut cx = Cx::new(&mut setup, &claim);
        if let Err(why) = after(&harness, &mut cx) {
            failures.push(format!("crash at clock read {k} of {counted}: {why}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn reviewer_writes(harness: &Harness) {
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan {
        writes: vec![(String::from("notes.txt"), String::from("I fixed it myself"))],
        ..SessionPlan::says(Submitted::Pass, "fixed it for you")
    });
}

fn work_then_review(_: &Harness, cx: &mut Cx<'_>) -> Result<Reviewed, Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it"))? else {
        panic!("not done");
    };
    cx.review(&workspace, &candidate, &review_ask())
}

#[test]
fn a_crash_anywhere_in_a_review_whose_reviewer_wrote_still_gives_no_verdict() {
    crash_sweep(
        reviewer_writes,
        |harness, cx| work_then_review(harness, cx).map(drop),
        |harness, cx| {
            let reviewed = work_then_review(harness, cx).map_err(|stop| stop.to_string())?;
            match reviewed {
                Reviewed::NoVerdict { why } if why.contains("notes.txt") => Ok(()),
                other => Err(format!("the review replayed as {other:?}")),
            }
        },
    );
}

fn first_then_continued(harness: &Harness) {
    harness.plan(SessionPlan::done("hello there"));
    harness.plan(SessionPlan::done("hello, world"));
}

fn continue_the_first(harness: &Harness, cx: &mut Cx<'_>) -> Result<(SessionRef, Said), Stop> {
    let workspace = cx.workspace()?;
    let first = cx.session(&workspace, &ask("fix it"))?;
    let earlier = first.session().unwrap().clone();
    if harness.dir.path().join("forget-transcripts").exists() {
        let _ = std::fs::remove_dir_all(harness.dir.path().join(CLAUDE_PROJECTS));
    }
    let again = cx.session(&workspace, &fix_after_review(FINDINGS, earlier.clone()))?;
    Ok((earlier, again))
}

#[test]
fn a_continued_session_replayed_after_its_transcript_went_says_the_session_it_resumed() {
    crash_sweep(
        first_then_continued,
        |harness, cx| continue_the_first(harness, cx).map(drop),
        |harness, cx| {
            std::fs::write(harness.dir.path().join("forget-transcripts"), "").unwrap();
            let (earlier, again) =
                continue_the_first(harness, cx).map_err(|stop| stop.to_string())?;
            let starts = claude_starts(harness);
            let resumed = starts.get(1).and_then(|spec| arg_after(spec, "--resume"));
            let said = again.session().map(SessionRef::id);
            match resumed {
                Some(id) if said == Some(id) && id == earlier.id() => Ok(()),
                Some(id) => Err(format!("it resumed {id} and says {said:?}")),
                None if said != Some(earlier.id()) => Ok(()),
                None => Err(format!("it started fresh and says {said:?}")),
            }
        },
    );
}

#[test]
fn a_diff_too_long_for_the_prompt_is_handed_to_the_reviewer_as_a_file() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let long = "a line of the long file\n".repeat(4000);
    harness.plan(SessionPlan::writes("long.txt", &long));
    harness.plan(SessionPlan::says(Submitted::Pass, "read it"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it")).unwrap() else {
        panic!("not done");
    };
    let reviewed = cx.review(&workspace, &candidate, &review_ask()).unwrap();
    assert!(matches!(reviewed, Reviewed::Pass { .. }), "{reviewed:?}");
    let prompt = prompt_of(&claude_starts(&harness)[1]);
    assert!(prompt.len() < lane::DIFF_IN_PROMPT_MAX, "{}", prompt.len());
    assert!(prompt.contains("too long to show here"), "{prompt}");
    assert!(prompt.contains("long.txt"), "{prompt}");
    let handed = std::fs::read_to_string(workspace.path.join(".wf-gathered/review.diff")).unwrap();
    assert!(handed.contains("+a line of the long file"));
}

fn done_with(cx: &mut Cx<'_>, workspace: &lane::Workspace) -> lane::Candidate {
    match cx.session(workspace, &ask("fix it")).unwrap() {
        Said::Done { candidate, .. } => candidate,
        other => panic!("{other:?}"),
    }
}

fn whole_change_file(workspace: &lane::Workspace) -> String {
    std::fs::read_to_string(
        workspace
            .path
            .join(lane::GATHERED_DIR)
            .join(lane::REVIEW_DIFF),
    )
    .unwrap()
}

fn reviews_prompt(harness: &Harness) -> String {
    prompt_of(claude_starts(harness).last().unwrap())
}

#[test]
fn a_review_after_a_fix_gets_the_findings_and_only_the_fix_and_a_file_with_the_whole_change() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    harness.plan(SessionPlan::writes("first.txt", "seen by the first review"));
    let first = done_with(&mut cx, &workspace);
    harness.plan(SessionPlan::says(Submitted::Fix, FINDINGS));
    cx.review(&workspace, &first, &review_ask()).unwrap();
    harness.plan(SessionPlan::writes("second.txt", "the fix"));
    let second = done_with(&mut cx, &workspace);
    harness.plan(SessionPlan::ends(vec![support::exited(0)]));
    let unserved = cx.review(&workspace, &second, &review_ask()).unwrap();
    assert!(
        matches!(unserved, Reviewed::NoVerdict { .. }),
        "{unserved:?}"
    );
    harness.plan(SessionPlan::says(Submitted::Pass, "fixed"));
    cx.review(&workspace, &second, &review_ask()).unwrap();
    let prompt = reviews_prompt(&harness);
    let verdict = prompt.find(FINDINGS).unwrap();
    let fix = prompt.find("+the fix").unwrap();
    assert!(verdict < fix, "{prompt}");
    assert!(prompt.contains(first.commit()), "{prompt}");
    assert!(prompt.contains(second.commit()), "{prompt}");
    assert!(!prompt.contains("first.txt"), "{prompt}");
    assert!(prompt.contains("`.wf-gathered/review.diff`"), "{prompt}");
    let whole = whole_change_file(&workspace);
    assert!(whole.contains("+seen by the first review"), "{whole}");
    assert!(whole.contains("+the fix"), "{whole}");
}

fn merges_the_moved_branch(greeting: &str) -> SessionPlan {
    let words = |args: &[&str]| args.iter().map(|arg| String::from(*arg)).collect();
    SessionPlan {
        git_first: vec![
            words(&["fetch", "-q", "origin"]),
            words(&["merge", "-q", "--no-commit", "-s", "ours", "origin/main"]),
            words(&["checkout", "-q", "origin/main", "--", "other.txt"]),
        ],
        ..SessionPlan::done(greeting)
    }
}

#[test]
fn a_review_after_a_resolved_conflict_shows_the_resolution_and_not_what_the_branch_brought() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let first = done_with(&mut cx, &workspace);
    harness.plan(SessionPlan::says(Submitted::Pass, "right"));
    cx.review(&workspace, &first, &review_ask()).unwrap();
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    support::push_elsewhere(&harness.origin, "other.txt", "brought by the branch");
    harness.plan(merges_the_moved_branch("hi, world"));
    let resolved = done_with(&mut cx, &workspace);
    let parents = support::git(&workspace.path, &["log", "-1", "--format=%P"]);
    assert_eq!(parents.split(' ').count(), 2, "{parents}");
    harness.plan(SessionPlan::says(Submitted::Pass, "both sides are kept"));
    cx.review(&workspace, &resolved, &review_ask()).unwrap();
    let prompt = reviews_prompt(&harness);
    assert!(prompt.contains("passed it"), "{prompt}");
    assert!(prompt.contains("\n+hi, world"), "{prompt}");
    assert!(prompt.contains("\n-hello, world"), "{prompt}");
    assert!(prompt.contains("\n-hi\n"), "{prompt}");
    assert!(prompt.contains("CONFLICT (content)"), "{prompt}");
    assert!(
        !prompt.contains("other.txt") && !prompt.contains("brought by the branch"),
        "a diff between the two reviewed commits shows what the branch brought: {prompt}"
    );
    let whole = whole_change_file(&workspace);
    assert!(whole.contains("\n+hi, world"), "{whole}");
    assert!(!whole.contains("other.txt"), "{whole}");
}

#[test]
fn a_review_after_a_conflict_resolved_as_git_left_it_shows_the_conflict_and_the_whole_change() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let first = done_with(&mut cx, &workspace);
    harness.plan(SessionPlan::says(Submitted::Pass, "right"));
    cx.review(&workspace, &first, &review_ask()).unwrap();
    support::push_elsewhere(&harness.origin, "other.txt", "brought by the branch");
    let elsewhere = support::cloned_elsewhere(&harness.origin);
    support::git(&elsewhere, &["rm", "-q", GREETING]);
    support::git(&elsewhere, &["commit", "-q", "-m", "drop the greeting"]);
    support::git(&elsewhere, &["push", "-q", "origin", "main"]);
    harness.plan(merges_the_moved_branch("hello, world"));
    let resolved = done_with(&mut cx, &workspace);
    let parents = support::git(&workspace.path, &["log", "-1", "--format=%P"]);
    assert_eq!(parents.split(' ').count(), 2, "{parents}");
    harness.plan(SessionPlan::says(Submitted::Pass, "the file is wanted"));
    cx.review(&workspace, &resolved, &review_ask()).unwrap();
    let prompt = reviews_prompt(&harness);
    assert!(prompt.contains("passed it"), "{prompt}");
    assert!(prompt.contains("CONFLICT (modify/delete)"), "{prompt}");
    assert!(prompt.contains("holds exactly what git left"), "{prompt}");
    assert!(!prompt.contains("Nothing changed since"), "{prompt}");
    assert!(!prompt.contains("conflict markers"), "{prompt}");
    assert!(prompt.contains("\n+hello, world"), "{prompt}");
}

#[test]
fn a_review_whose_only_earlier_one_gave_no_verdict_is_asked_as_the_first_was() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let candidate = done_with(&mut cx, &workspace);
    let base = support::remote_head(&harness);
    let diff = support::git(&workspace.path, &["diff", &base, candidate.commit()]);
    let expected = lane::review_prompt(
        &review_ask().prompt,
        &format!(
            "\n\n## The change under review\n\nCommit {}, against {base}, where it meets the branch it lands on. The work tree you are in holds it.\n\n```diff\n{diff}\n```\n",
            candidate.commit()
        ),
        lane::ReviewChoice::PassOrFix,
        false,
        &[String::from("/opt/wf/bin/wf"), String::from("submit")],
    );
    harness.plan(SessionPlan::ends(vec![support::exited(0)]));
    cx.review(&workspace, &candidate, &review_ask()).unwrap();
    assert_eq!(reviews_prompt(&harness), expected);
    harness.plan(SessionPlan::says(Submitted::Pass, "right"));
    cx.review(&workspace, &candidate, &review_ask()).unwrap();
    assert_eq!(reviews_prompt(&harness), expected);
}

#[test]
fn a_second_review_of_the_same_commit_gets_the_verdict_and_the_whole_change() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let candidate = done_with(&mut cx, &workspace);
    for _ in 0..2 {
        harness.plan(SessionPlan::says(Submitted::Pass, "right"));
        cx.review(&workspace, &candidate, &review_ask()).unwrap();
    }
    let prompt = reviews_prompt(&harness);
    assert!(prompt.contains("passed it"), "{prompt}");
    assert!(prompt.contains("Nothing changed since"), "{prompt}");
    assert!(prompt.contains("\n+hello, world"), "{prompt}");
}

#[test]
fn a_fix_too_long_for_the_prompt_is_a_file_beside_the_whole_change() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let first = done_with(&mut cx, &workspace);
    harness.plan(SessionPlan::says(Submitted::Fix, FINDINGS));
    cx.review(&workspace, &first, &review_ask()).unwrap();
    let long = "a line of the long fix\n".repeat(4000);
    harness.plan(SessionPlan::writes("long.txt", &long));
    let second = done_with(&mut cx, &workspace);
    harness.plan(SessionPlan::says(Submitted::Pass, "read it"));
    cx.review(&workspace, &second, &review_ask()).unwrap();
    let prompt = reviews_prompt(&harness);
    assert!(prompt.len() < lane::DIFF_IN_PROMPT_MAX, "{}", prompt.len());
    assert!(prompt.contains(FINDINGS), "{prompt}");
    assert!(
        prompt.contains("`.wf-gathered/since-review.diff`"),
        "{prompt}"
    );
    let gathered = workspace.path.join(lane::GATHERED_DIR);
    let since = std::fs::read_to_string(gathered.join(lane::SINCE_REVIEW_DIFF)).unwrap();
    assert!(since.contains("+a line of the long fix"));
    assert!(!since.contains(GREETING));
    assert!(whole_change_file(&workspace).contains("\n+hello, world"));
}

const REVIEWER_OUTPUT: &str = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"greeting.txt"}},{"type":"tool_use","name":"Bash","input":{"command":"git log -1"}},{"type":"tool_use","name":"Bash","input":{"command":"wf submit --outcome pass --report right"}}]}}
{"type":"result","subtype":"success","duration_ms":900,"num_turns":2,"total_cost_usd":0.125}
"#;

#[test]
fn a_reviewers_tool_calls_are_logged_like_a_sessions_under_the_review_step() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan {
        output: Some(String::from(REVIEWER_OUTPUT)),
        ..SessionPlan::says(Submitted::Pass, "right")
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (reviewed, capture) = captured(|| {
        let workspace = cx.workspace().unwrap();
        let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it")).unwrap() else {
            panic!("not done");
        };
        cx.review(&workspace, &candidate, &review_ask()).unwrap()
    });
    assert!(matches!(reviewed, Reviewed::Pass { .. }), "{reviewed:?}");
    let session_tools = capture.named("session.tool");
    let review_tools = capture.named("review.tool");
    assert_eq!(
        review_tools
            .iter()
            .map(|call| (
                call["n"].as_str(),
                call["tool"].as_str(),
                call["input"].as_str()
            ))
            .collect::<Vec<_>>(),
        [
            ("0", "Read", r#"{"file_path":"greeting.txt"}"#),
            ("1", "Bash", "git log -1"),
            ("2", "Bash", "wf submit --outcome pass --report right"),
        ]
    );
    let fields = |call: &support::Fields| -> Vec<String> {
        call.keys()
            .filter(|name| !name.starts_with("span"))
            .cloned()
            .collect()
    };
    assert_eq!(
        fields(&review_tools[0]),
        fields(&session_tools[0]),
        "a reviewer's call carries the fields a session's does"
    );
    let ended = capture.named("review.ended");
    assert_eq!(ended.len(), 1);
    for call in &review_tools {
        assert_eq!(call["job"], ended[0]["job"]);
        assert_eq!(call["span"], "step");
        assert_eq!(call["span.kind"], "review");
        assert_eq!(call["span.unit"], call["unit"]);
    }
    assert_ne!(review_tools[0]["job"], session_tools[0]["job"]);
    assert_eq!(ended[0]["tool_calls"], "3");
    assert_eq!(ended[0]["turns"], "2");
    assert_eq!(ended[0]["cost_micro_usd"], "125000");
    assert_eq!(ended[0]["submit"], "/opt/wf/bin/wf submit");
    assert_eq!(
        ended[0]["workspace"],
        capture.named("session.ended")[0]["workspace"]
    );
}

const TOKEN_FIELDS: [&str; 3] = ["input_tokens", "cached_input_tokens", "output_tokens"];
const PARTIAL_MARK: &str = "tokens_are_partial";

fn output_with_usage(input: u64, written: u64, cached: u64, output: u64) -> Option<String> {
    Some(format!(
        "{}\n",
        serde_json::json!({"type": "result", "subtype": "success", "usage": {
            "input_tokens": input,
            "cache_creation_input_tokens": written,
            "cache_read_input_tokens": cached,
            "output_tokens": output,
        }})
    ))
}

#[test]
fn a_session_and_its_review_log_their_tokens_with_the_effect_that_ran_them() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        output: output_with_usage(20, 30, 100, 12),
        ..SessionPlan::done("hello, world")
    });
    harness.plan(SessionPlan {
        output: output_with_usage(1, 2, 40, 5),
        ..SessionPlan::says(Submitted::Pass, "right")
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (_, capture) = captured(|| {
        let workspace = cx.workspace().unwrap();
        let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it")).unwrap() else {
            panic!("not done");
        };
        cx.review(&workspace, &candidate, &review_ask()).unwrap()
    });
    for (event, kind, tokens) in [
        ("session.ended", "session", ["50", "100", "12"]),
        ("review.ended", "review", ["3", "40", "5"]),
    ] {
        let effect: i64 = harness
            .sql()
            .query_row("SELECT id FROM effect WHERE kind = ?1", [kind], |row| {
                row.get(0)
            })
            .unwrap();
        let ended = capture.named(event);
        assert_eq!(ended.len(), 1, "{event}");
        assert_eq!(TOKEN_FIELDS.map(|name| ended[0][name].as_str()), tokens);
        assert!(!ended[0].contains_key(PARTIAL_MARK), "{:?}", ended[0]);
        assert_eq!(ended[0]["unit"], "1");
        assert_eq!(ended[0]["attempt"], "1");
        assert_eq!(ended[0]["effect"], effect.to_string(), "{event}");
    }
}

#[test]
fn a_session_and_a_review_without_a_result_line_log_their_messages_tokens_as_partial() {
    let cut_off = r#"{"type":"assistant","message":{"id":"msg_0","content":[],"usage":{"input_tokens":2,"cache_creation_input_tokens":3,"cache_read_input_tokens":4,"output_tokens":1}}}
{"type":"assistant","message":{"id":"msg_0","content":[],"usage":{"input_tokens":2,"cache_creation_input_tokens":3,"cache_read_input_tokens":4,"output_tokens":6}}}
{"type":"assistant","message":{"id":"msg_1","content":[],"usage":{"input_tokens":1,"cache_creation_input_tokens":1,"cache_read_input_tokens":7,"output_tokens":2}}}
"#;
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        output: Some(String::from(cut_off)),
        ..SessionPlan::done("hello, world")
    });
    harness.plan(SessionPlan {
        output: Some(String::from(cut_off)),
        ..SessionPlan::says(Submitted::Pass, "right")
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (_, capture) = captured(|| {
        let workspace = cx.workspace().unwrap();
        let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it")).unwrap() else {
            panic!("not done");
        };
        cx.review(&workspace, &candidate, &review_ask()).unwrap()
    });
    for event in ["session.ended", "review.ended"] {
        let ended = capture.named(event);
        assert_eq!(ended.len(), 1, "{event}");
        assert_eq!(
            TOKEN_FIELDS.map(|name| ended[0][name].as_str()),
            ["7", "11", "8"],
            "{event}"
        );
        assert_eq!(ended[0][PARTIAL_MARK], "true", "{event}");
    }
}

#[test]
fn a_session_that_reports_no_usage_logs_no_token_fields() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        output: Some(String::from(
            r#"{"type":"assistant","message":{"id":"msg_0","content":[]}}
"#,
        )),
        ..SessionPlan::ends(vec![support::exited(1)])
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (_, capture) = captured(|| {
        let workspace = cx.workspace().unwrap();
        cx.session(&workspace, &ask("fix it")).unwrap()
    });
    let ended = capture.named("session.ended");
    assert_eq!(ended.len(), 1);
    for name in TOKEN_FIELDS.into_iter().chain([PARTIAL_MARK]) {
        assert!(!ended[0].contains_key(name), "{name}: {:?}", ended[0]);
    }
}

const INIT: &str = r#"{"type":"system","subtype":"init","session_id":"s","model":"claude-haiku-5-5"}
"#;

#[test]
fn a_session_and_its_review_log_the_model_asked_for_and_the_model_that_answered() {
    let choices = [
        WorkerChoice::default(),
        WorkerChoice::model("haiku"),
        WorkerChoice::named("editor"),
        WorkerChoice {
            name: Some("editor".into()),
            ..WorkerChoice::model("other")
        },
    ];
    for choice in choices {
        let harness = Harness::new();
        let claim = harness.claim("fix the greeting");
        harness.plan(SessionPlan {
            output: Some(INIT.to_owned()),
            ..SessionPlan::done("hello, world")
        });
        harness.plan(SessionPlan {
            output: Some(INIT.to_owned()),
            ..SessionPlan::says(Submitted::Pass, "right")
        });
        let mut store = harness.store();
        let worker = harness.worker.clone().effort(lane::Effort::High);
        let mut setup = harness.setup(&mut store, &worker);
        register_codex(&harness, &mut setup);
        let mut cx = Cx::new(&mut setup, &claim);
        let (_, capture) = captured(|| {
            let workspace = cx.workspace().unwrap();
            let mut request = ask("fix it, naïvely");
            request.worker = Some(choice.clone());
            let Said::Done { candidate, .. } = cx.session(&workspace, &request).unwrap() else {
                panic!("not done");
            };
            let mut review = review_ask();
            review.worker = Some(choice.clone());
            cx.review(&workspace, &candidate, &review).unwrap()
        });
        let selected = capture.named("worker.selected");
        let starts = harness.os.starts();
        assert_eq!((selected.len(), starts.len()), (2, 2), "{choice:?}");
        for (event, spec) in selected.iter().zip(&starts) {
            assert_eq!(
                Some(event["model"].as_str()),
                arg_after(spec, "--model"),
                "{choice:?}"
            );
            assert_eq!(
                event.get("effort").map(String::as_str),
                arg_after(spec, "--effort"),
                "{choice:?}"
            );
            if choice.name.is_none() {
                assert_eq!(event["effort"], "high", "{choice:?}");
            }
            assert_eq!(event["prompt_bytes"], prompt_of(spec).len().to_string());
            if let Some(asked) = &choice.model {
                assert_eq!(&event["model"], asked);
            }
        }
        assert_eq!(selected[0]["permission_mode"], "accept_edits");
        assert_eq!(selected[1]["permission_mode"], "read_only");
        for name in ["session.ended", "review.ended"] {
            let ended = capture.named(name);
            assert_eq!(ended.len(), 1, "{name}");
            assert_eq!(
                ended[0].get("reported_model").map(String::as_str),
                choice.name.is_none().then_some("claude-haiku-5-5"),
                "{name} of {choice:?}"
            );
        }
    }
}

#[test]
fn a_named_codex_review_cannot_write_or_resume_and_a_missing_worker_never_launches() {
    let h = Harness::new();
    let claim = h.claim("mixed");
    let mut store = h.store();
    let mut setup = h.setup(&mut store, &h.worker);
    setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
    setup.named_workers.insert(
        "reader".into(),
        std::sync::Arc::new(lane::Codex::new("test")),
    );
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    let mut request = ask("fix");
    request.worker = Some(WorkerChoice::named("missing"));
    let why = cx.session(&tree, &request).unwrap_err().to_string();
    assert!(why.contains("missing") && why.contains("reader"), "{why}");
    assert!(h.os.starts().is_empty());
    reviewer_writes(&h);
    let Said::Done { candidate, .. } = cx.session(&tree, &ask("fix")).unwrap() else {
        panic!()
    };
    let mut review = review_ask();
    review.worker = Some(WorkerChoice {
        name: Some("reader".into()),
        ..WorkerChoice::model("other")
    });
    assert!(
        matches!(cx.review(&tree,&candidate,&review).unwrap(),Reviewed::NoVerdict{why} if why.contains("undone"))
    );
    assert!(!tree.path.join("notes.txt").exists());
    let starts = starts_of(&h, "codex");
    assert_eq!(starts.len(), 1);
    assert_eq!(arg_after(&starts[0], "--sandbox"), Some("read-only"));
    let dir = std::path::Path::new(&starts[0].env["TMPDIR"]);
    assert!(
        !dir.starts_with("/tmp") && !dir.exists(),
        "give the reviewer a temporary folder outside /tmp and remove it afterwards"
    );
    assert_eq!(arg_after(&starts[0], "--model"), Some("other"));
    assert!(!starts[0].command.iter().any(|s| s == "resume"));
}

#[test]
fn each_session_runs_at_the_effort_it_names_and_a_continued_one_keeps_its_conversation() {
    use lane::Effort::{High, Low, Max, Medium};
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let worker = harness.worker.clone().effort(Medium);
    let mut setup = harness.setup(&mut store, &worker);
    register_codex(&harness, &mut setup);
    let mut cx = Cx::new(&mut setup, &claim);
    for text in ["one", "two", "three", "four"] {
        harness.plan(SessionPlan::done(text));
    }
    harness.plan(SessionPlan::says(Submitted::Pass, "right"));
    let (_, capture) = captured(|| {
        let tree = cx.workspace().unwrap();
        let mut quick = ask("a quick edit");
        quick.worker = Some(WorkerChoice::default().effort(Low));
        let session = cx.session(&tree, &quick).unwrap().session().cloned();
        let mut careful = fix_after_review(FINDINGS, session.clone().unwrap());
        careful.worker = Some(WorkerChoice::model("opus").effort(High));
        let said = cx.session(&tree, &careful).unwrap();
        assert_eq!(said.session(), session.as_ref());
        cx.session(&tree, &ask("no effort named")).unwrap();
        let mut codex = ask("the other provider");
        codex.worker = Some(WorkerChoice::named("editor").effort(High));
        let Said::Done { candidate, .. } = cx.session(&tree, &codex).unwrap() else {
            panic!("not done");
        };
        let mut review = review_ask();
        review.worker = Some(WorkerChoice::default().effort(Max));
        cx.review(&tree, &candidate, &review).unwrap();
    });
    let logged: Vec<String> = capture
        .named("worker.selected")
        .iter()
        .map(|event| event["effort"].clone())
        .collect();
    assert_eq!(logged, ["low", "high", "medium", "high", "max"]);
    let claude = claude_starts(&harness);
    let told: Vec<_> = claude
        .iter()
        .map(|spec| arg_after(spec, "--effort"))
        .collect();
    assert_eq!(
        told,
        [Some("low"), Some("high"), Some("medium"), Some("max")]
    );
    assert_eq!(
        arg_after(&claude[1], "--resume"),
        arg_after(&claude[0], "--session-id")
    );
    let codex = &starts_of(&harness, "codex")[0].command;
    assert!(
        codex
            .windows(2)
            .any(|pair| pair == ["-c", r#"model_reasoning_effort="high""#]),
        "{codex:?}"
    );
}

#[test]
fn a_session_journaled_before_a_choice_could_name_an_effort_replays_unchanged() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    register_codex(&harness, &mut setup);
    let mut request = ask("fix it");
    request.worker = Some(WorkerChoice {
        name: Some("editor".into()),
        ..WorkerChoice::model("other").read_only()
    });
    harness.plan(SessionPlan::done("hello, world"));
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    let first = cx.session(&tree, &request).unwrap();
    let journaled = harness
        .sql()
        .execute(
            "UPDATE effect SET input = json_set(input, '$.worker', json(?1)) WHERE kind = 'session'",
            [r#"{"name":"editor","model":"other","permission_mode":"read_only"}"#],
        )
        .unwrap();
    assert_eq!(journaled, 1);
    let mut replay = Cx::new(&mut setup, &claim);
    let tree = replay.workspace().unwrap();
    assert_eq!(replay.session(&tree, &request).unwrap(), first);
    assert_eq!(harness.os.starts().len(), 1);
    request.worker = request
        .worker
        .map(|choice| choice.effort(lane::Effort::Low));
    let mut replay = Cx::new(&mut setup, &claim);
    let tree = replay.workspace().unwrap();
    assert!(matches!(
        replay.session(&tree, &request),
        Err(Stop::Diverged { .. })
    ));
}

fn register_codex(h: &Harness, setup: &mut lane::Setup<'_>) {
    let mut worker = lane::Codex::new("test");
    worker.sessions = Some(h.dir.path().join("sessions"));
    setup
        .named_workers
        .insert("editor".into(), std::sync::Arc::new(worker));
    setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
}

const NATIVE: &str = "00000000-0000-7000-8000-000000000002";

fn mixed_steps(h: &Harness, cx: &mut Cx<'_>) -> Result<(), Stop> {
    let tree = cx.workspace()?;
    let history = h.dir.path().join("sessions/2026/01/01");
    std::fs::create_dir_all(&history).unwrap();
    std::fs::write(
        history.join(format!("rollout-{NATIVE}.jsonl")),
        serde_json::json!({"type":"session_meta","payload":{"id":NATIVE,"cwd":tree.path}})
            .to_string(),
    )
    .unwrap();
    let mut first = ask("implement");
    first.worker = Some(WorkerChoice::named("editor"));
    let Said::Done {
        candidate, session, ..
    } = cx.session(&tree, &first)?
    else {
        panic!()
    };
    assert_ne!(session.id(), NATIVE);
    let Reviewed::Fix { findings } = cx.review(&tree, &candidate, &review_ask())? else {
        panic!()
    };
    let mut again = fix_after_review(&findings, session.clone());
    again.worker = Some(WorkerChoice::model("replacement"));
    let fixed = cx.session(&tree, &again)?;
    assert_eq!(fixed.session(), Some(&session));
    Ok(())
}

#[test]
fn replay_at_every_clock_read_recovers_the_native_id_for_exactly_one_fix() {
    crash_sweep(
        |h| {
            h.plan(SessionPlan {
                output: Some(
                    serde_json::json!({"type":"thread.started","thread_id":NATIVE}).to_string(),
                ),
                ..SessionPlan::done("hello")
            });
            h.plan(SessionPlan::says(Submitted::Fix, FINDINGS));
            h.plan(SessionPlan::done("hello, world"));
        },
        mixed_steps,
        |h, cx| {
            mixed_steps(h, cx).map_err(|stop| stop.to_string())?;
            let starts = starts_of(h, "codex");
            assert_eq!(starts.len(), 2);
            assert_eq!(arg_after(&starts[1], "resume"), Some(NATIVE));
            assert_eq!(arg_after(&starts[1], "--model"), Some("replacement"));
            assert_eq!(starts_of(h, "claude").len(), 1);
            assert_eq!(
                h.sql()
                    .query_row("SELECT count(*) FROM submission", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                3
            );
            Ok(())
        },
    );
}

#[test]
fn switching_worker_keeps_the_tree_but_never_resumes_the_other_conversation() {
    let h = Harness::new();
    let claim = h.claim("switch");
    let mut store = h.store();
    let mut setup = h.setup(&mut store, &h.worker);
    register_codex(&h, &mut setup);
    setup
        .named_workers
        .insert("another".into(), std::sync::Arc::new(h.worker.clone()));
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    let mut first = ask("initial");
    first.worker = Some(WorkerChoice::named("editor"));
    h.plan(SessionPlan::done("hello"));
    let original = cx
        .session(&tree, &first)
        .unwrap()
        .session()
        .unwrap()
        .clone();
    let mut next = fix_after_review(FINDINGS, original.clone());
    h.plan(SessionPlan::done("second"));
    let fresh = cx.session(&tree, &next).unwrap();
    assert_ne!(
        fresh.session().unwrap().id(),
        original.id(),
        "missing native history requires a fresh session"
    );
    next.worker = Some(WorkerChoice::named("another"));
    h.plan(SessionPlan::done("third"));
    let switched = cx.session(&tree, &next).unwrap();
    assert_ne!(switched.session().unwrap().id(), original.id());
    let claude = starts_of(&h, "claude");
    assert_eq!(claude.len(), 1);
    assert!(arg_after(&claude[0], "--resume").is_none());
    assert_eq!(starts_of(&h, "codex").len(), 2);
    assert_eq!(claude[0].dir, tree.path);
    let mut replay = Cx::new(&mut setup, &claim);
    let tree = replay.workspace().unwrap();
    assert_eq!(
        replay.session(&tree, &first).unwrap().session(),
        Some(&original)
    );
    next.worker = Some(WorkerChoice::named("editor"));
    assert!(matches!(
        replay.session(&tree, &next),
        Err(Stop::Diverged { .. })
    ));
    assert_eq!(h.os.starts().len(), 3);
    setup
        .named_workers
        .insert("editor".into(), std::sync::Arc::new(h.worker.clone()));
    setup.settings.build = support::next_build().into();
    let mut rebound = Cx::new(&mut setup, &claim);
    let tree = rebound.workspace().unwrap();
    assert!(matches!(
        rebound.session(&tree, &first),
        Err(Stop::FromAnotherBuild { .. })
    ));
    assert_eq!(h.os.starts().len(), 3);
}

#[test]
fn a_late_thread_id_after_a_crash_beats_a_newer_thread_in_the_same_checkout() {
    let h = Harness::new();
    let claim = h.claim("late id");
    let mut store = h.store();
    let mut setup = h.setup(&mut store, &h.worker);
    register_codex(&h, &mut setup);
    let mut first = ask("first");
    first.worker = Some(WorkerChoice::named("editor"));
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    h.plan(SessionPlan {
        output: Some(String::new()),
        then: vec![os::Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done("first")
    });
    h.clock
        .on_sleep(|_| panic!("lane stopped before thread.started"));
    assert!(catch_unwind(AssertUnwindSafe(|| cx.session(&tree, &first))).is_err());
    h.clock.clear_on_sleep();
    let job = &starts_of(&h, "codex")[0];
    let started =
        |id: &str| serde_json::json!({"type":"thread.started","thread_id":id}).to_string();
    std::fs::write(&job.output, started(NATIVE)).unwrap();
    h.os.set(&job.name, support::exited(0));
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    let original = cx
        .session(&tree, &first)
        .unwrap()
        .session()
        .unwrap()
        .clone();
    let other = "00000000-0000-7000-8000-000000000004";
    let history = h.dir.path().join("sessions/2026/01/01");
    std::fs::create_dir_all(&history).unwrap();
    for id in [NATIVE, other] {
        std::fs::write(
            history.join(format!("rollout-{id}.jsonl")),
            serde_json::json!({"type":"session_meta","payload":{"id":id,"cwd":tree.path}})
                .to_string(),
        )
        .unwrap();
    }
    h.plan(SessionPlan {
        output: Some(started(other)),
        ..SessionPlan::done("second")
    });
    let second = cx
        .session(&tree, &first)
        .unwrap()
        .session()
        .unwrap()
        .clone();
    assert_ne!(second.id(), original.id());
    for session in [original, second] {
        h.plan(SessionPlan::done("fix"));
        cx.session(&tree, &fix_after_review(FINDINGS, session))
            .unwrap();
    }
    let starts = starts_of(&h, "codex");
    assert_eq!(starts.len(), 4);
    assert_eq!(arg_after(&starts[2], "resume"), Some(NATIVE));
    assert_eq!(arg_after(&starts[3], "resume"), Some(other));
}

fn may_ask_for_another_approach() -> ReviewAsk {
    ReviewAsk {
        another_approach: Some(lane::AnotherApproach {
            must_choose_after_fixes: 2,
        }),
        ..review_ask()
    }
}

const DEAF: &str = "The greeting is written by hand. A new try has to read who it greets.";

#[test]
fn another_approach_is_a_verdict_only_where_the_review_offers_it() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let candidate = done_with(&mut cx, &workspace);
    harness.plan(SessionPlan::says(Submitted::Pass, "right"));
    cx.review(&workspace, &candidate, &review_ask()).unwrap();
    assert!(!reviews_prompt(&harness).contains("another-approach"));
    harness.plan(SessionPlan::says(Submitted::AnotherApproach, DEAF));
    let asked = cx
        .review(&workspace, &candidate, &may_ask_for_another_approach())
        .unwrap();
    assert!(
        matches!(&asked, Reviewed::AnotherApproach { why } if why == DEAF),
        "{asked:?}"
    );
    assert!(reviews_prompt(&harness).contains("--outcome another-approach"));
}

#[test]
fn starting_over_puts_every_file_back_and_keeps_the_refused_commit_in_the_branch() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    harness.plan(SessionPlan {
        writes: vec![(String::from("by_hand.txt"), String::from("hello, world"))],
        ..SessionPlan::done("hello, world")
    });
    let first = done_with(&mut cx, &workspace);
    harness.plan(SessionPlan::says(Submitted::AnotherApproach, DEAF));
    cx.review(&workspace, &first, &may_ask_for_another_approach())
        .unwrap();
    let tries = cx.tries().unwrap();
    let [refused_try, now] = &tries[..] else {
        panic!("the refused try and the one that begins: {tries:?}");
    };
    assert_eq!(refused_try.reports, ["wrote hello, world"]);
    assert_eq!(*now, lane::Try::default());
    let refused = refused_try.refused.clone().unwrap();
    assert_eq!(
        (refused.commit.as_str(), refused.why.as_str()),
        (first.commit(), DEAF)
    );
    assert!(!refused.put_back);

    std::fs::write(workspace.path.join("left.txt"), "never handed in").unwrap();
    let base = support::remote_head(&harness);
    let in_tree = |args: &[&str]| support::git(&workspace.path, args);
    let died = support::dying_before_the_result(&harness, || cx.start_over(&workspace, &refused));
    assert!(died.is_err(), "{died:?}");
    let head = in_tree(&["rev-parse", "HEAD"]);
    let titles = in_tree(&["log", "--reverse", "--format=%s", &format!("{base}..")]);
    assert_eq!(
        titles.lines().collect::<Vec<_>>(),
        [
            "unit 1: fix the greeting",
            "unit 1, attempt 1, session 1: Work left before a new try",
            "unit 1, attempt 1, session 1: Start over from the base branch",
        ]
    );
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    assert_eq!(done_with(&mut cx, &workspace), first);
    cx.review(&workspace, &first, &may_ask_for_another_approach())
        .unwrap();
    cx.start_over(&workspace, &refused).unwrap();
    assert_eq!(in_tree(&["rev-parse", "HEAD"]), head);
    assert_eq!(in_tree(&["diff", "--name-only", &base]), "");
    assert_eq!(in_tree(&["status", "--porcelain"]), "");
    in_tree(&["merge-base", "--is-ancestor", first.commit(), "HEAD"]);
    assert!(cx.tries().unwrap()[0].refused.as_ref().unwrap().put_back);

    harness.plan(SessionPlan::done("hello, reader"));
    let second = done_with(&mut cx, &workspace);
    harness.plan(SessionPlan::says(Submitted::Pass, "right"));
    cx.review(&workspace, &second, &may_ask_for_another_approach())
        .unwrap();
    let prompt = reviews_prompt(&harness);
    assert!(prompt.contains("\n+hello, reader"), "{prompt}");
    assert!(prompt.contains("\n-hello\n"), "{prompt}");
    assert!(!prompt.contains("## The earlier review"), "{prompt}");
    assert!(!prompt.contains("by_hand.txt"), "{prompt}");
}
