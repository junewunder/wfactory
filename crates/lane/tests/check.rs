#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{
    Candidate, Check, Cx, Findings, Keyed, MustRunTests, NO_TEST_RAN, Outcome, RunCheck, Said,
    Stop, Verdict, Workspace,
};
use os::Observed;
use support::{
    GREETING, Harness, SessionPlan, captured, check, exited, fix_and_hand_back, greeting_checks,
    run_check, starts_of,
};

fn with_candidate<T>(
    harness: &Harness,
    work: impl FnOnce(&mut Cx<'_>, &Workspace, &Candidate) -> T,
) -> T {
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.os.on_stop(|_| Some(Observed::Absent));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix it")).unwrap()
    else {
        panic!("not done");
    };
    work(&mut cx, &workspace, &candidate)
}

#[test]
fn checks_run_in_order_and_a_pass_lists_every_check_that_passed() {
    let harness = Harness::new();
    harness.check_ends("lint", vec![exited(0)]);
    let verdict = with_candidate(&harness, |cx, workspace, candidate| {
        let mut checks = greeting_checks();
        checks.push(check("lint", "lint"));
        cx.check(workspace, candidate, &checks).unwrap()
    });
    let Verdict::Pass(checked) = verdict else {
        panic!("{verdict:?}");
    };
    assert_eq!(checked.checks(), ["greeting", "lint"]);
    let starts: Vec<String> = harness
        .os
        .starts()
        .into_iter()
        .map(|spec| spec.command[0].clone())
        .collect();
    assert_eq!(starts, ["claude", "check-greeting", "lint"]);
}

#[test]
fn a_check_that_cannot_run_is_no_verdict_and_the_rest_are_skipped() {
    let harness = Harness::new();
    harness.check_ends("missing-tool", vec![exited(127)]);
    let verdict = with_candidate(&harness, |cx, workspace, candidate| {
        let checks = [
            check("tool", "missing-tool"),
            check("greeting", "check-greeting"),
        ];
        cx.check(workspace, candidate, &checks).unwrap()
    });
    assert_eq!(
        verdict,
        Verdict::NoVerdict {
            check: String::from("tool"),
            why: String::from("could not run: exit 127")
        }
    );
    assert!(starts_of(&harness, "check-greeting").is_empty());
}

#[test]
fn a_check_past_its_limit_is_stopped_and_fails() {
    let harness = Harness::new();
    harness.check_ends(
        "slow",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let verdict = with_candidate(&harness, |cx, workspace, candidate| {
        let mut slow = run_check("slow", "slow");
        slow.time_limit = SignedDuration::from_mins(2);
        cx.check(workspace, candidate, &[Check::Run(slow)]).unwrap()
    });
    let Verdict::Fail(findings) = verdict else {
        panic!("{verdict:?}");
    };
    assert_eq!(
        (
            findings.check.as_str(),
            findings.exit,
            findings.why.as_str()
        ),
        ("slow", None, "ran past its limit of 2m")
    );
    assert_eq!(
        harness.os.stops(),
        vec![starts_of(&harness, "slow")[0].name.clone()]
    );
}

#[test]
fn a_failure_carries_the_last_4000_bytes_of_its_output() {
    let harness = Harness::new();
    let verdict = with_candidate(&harness, |cx, workspace, candidate| {
        cx.check(workspace, candidate, &[check("noisy", "noisy")])
            .unwrap()
    });
    let Verdict::Fail(Findings {
        exit, output_tail, ..
    }) = verdict
    else {
        panic!("{verdict:?}");
    };
    assert_eq!(exit, Some(1));
    assert_eq!(output_tail.len(), 4000);
    assert!(output_tail.ends_with("aaaTHE END\n"));
}

#[test]
fn a_units_commit_and_gate_leave_untracked_finder_files_out() {
    for source in [false, true] {
        let harness = Harness::new();
        let claim = harness.claim("write a source file");
        harness.check_ends("suite", vec![exited(0)]);
        let mut plan = SessionPlan::writes(".DS_Store", "view");
        if source {
            plan.writes.push(("src/lib.rs".into(), "fn f() {}".into()));
            plan.writes.push(("src/._lib.rs".into(), "sidecar".into()));
        }
        harness.plan(plan);
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        support::git(
            &workspace.path,
            &["config", "core.excludesFile", "/dev/null"],
        );
        let Said::Done { candidate, .. } =
            cx.session(&workspace, &support::ask("write it")).unwrap()
        else {
            panic!("not done");
        };
        if source {
            assert_eq!(
                support::git(
                    &workspace.path,
                    &["diff", "--name-only", &workspace.head, "HEAD"]
                ),
                "src/lib.rs"
            );
        } else {
            assert_eq!(candidate.commit(), workspace.head);
        }
        assert!(workspace.path.join(".DS_Store").exists());
        let verdict = cx
            .check(&workspace, &candidate, &[check("suite", "suite")])
            .unwrap();
        assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    }
}

#[test]
fn a_dirty_or_moved_work_tree_is_no_verdict_and_runs_nothing() {
    let harness = Harness::new();
    let (dirty, moved) = with_candidate(&harness, |cx, workspace, candidate| {
        std::fs::write(workspace.path.join("stray.txt"), "left behind").unwrap();
        let dirty = cx.check(workspace, candidate, &greeting_checks()).unwrap();
        support::git(&workspace.path, &["add", "-A"]);
        support::git(&workspace.path, &["commit", "-q", "-m", "moved on"]);
        let moved = cx.check(workspace, candidate, &greeting_checks()).unwrap();
        (dirty, moved)
    });
    for verdict in [dirty, moved] {
        assert_eq!(
            verdict,
            Verdict::NoVerdict {
                check: String::from("greeting"),
                why: String::from("the workspace is not at the candidate")
            }
        );
    }
    assert!(starts_of(&harness, "check-greeting").is_empty());
}

#[test]
fn the_same_check_on_the_same_commit_runs_once_in_an_attempt() {
    let harness = Harness::new();
    let ((first, second), capture) = captured(|| {
        with_candidate(&harness, |cx, workspace, candidate| {
            let first = cx.check(workspace, candidate, &greeting_checks()).unwrap();
            let second = cx.check(workspace, candidate, &greeting_checks()).unwrap();
            (first, second)
        })
    });
    assert_eq!(first, second);
    assert!(matches!(first, Verdict::Pass(_)));
    assert_eq!(starts_of(&harness, "check-greeting").len(), 1);
    assert_eq!(capture.named("check.reused").len(), 1);
}

#[test]
fn a_check_passed_in_an_earlier_attempt_is_not_run_again() {
    let harness = Harness::new();
    let first = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_hand_back,
        &first,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    let second = harness.claim_next("lane");
    assert_eq!(second.attempt, 2);
    harness.plan(SessionPlan::says(lane::Submitted::Done, "already right"));
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_hand_back,
        &second,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "check-greeting").len(), 1);
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    let second_tree = &starts_of(&harness, "claude")[1].dir;
    assert!(second_tree.ends_with("unit-1-a2"));
    let greeting = support::git(
        &harness.root,
        &["show", &format!("{}:{GREETING}", harness.branch(1))],
    );
    assert_eq!(greeting, "hello, world");
}

#[test]
fn a_gate_check_is_told_the_state_dir_unit_and_attempt_it_checks() {
    let harness = Harness::new();
    let (verdict, unit) = with_candidate(&harness, |cx, workspace, candidate| {
        (
            cx.check(workspace, candidate, &greeting_checks()).unwrap(),
            cx.unit(),
        )
    });
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    let started = &starts_of(&harness, "check-greeting")[0];
    assert_eq!(
        (
            started.env.get(lane::WF_STATE_DIR).map(String::as_str),
            started.env.get(lane::WF_UNIT).map(String::as_str),
            started.env.get(lane::WF_ATTEMPT).map(String::as_str),
        ),
        (
            harness.state_dir.to_str(),
            Some(unit.to_string().as_str()),
            Some("1"),
        )
    );
    assert_eq!(started.env["PATH"], "/usr/bin");
}

const BUILT_GREETING: &str = "greeting-built";

fn session_checks_then_gate(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    session_runs_then_gate_runs(cx, unit, built_greeting(), built_greeting())
}

fn built_greeting() -> RunCheck {
    run_check("greeting", BUILT_GREETING)
}

fn built_greeting_capped_at(memory_max: Option<u64>) -> RunCheck {
    RunCheck {
        memory_max,
        ..built_greeting()
    }
}

fn session_runs_then_gate_runs(
    cx: &mut Cx<'_>,
    unit: &tracker::Unit,
    in_session: RunCheck,
    at_gate: RunCheck,
) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    session_runs_then_gate_runs_in(cx, unit, &workspace, (in_session, at_gate))
}

fn session_runs_then_gate_runs_in(
    cx: &mut Cx<'_>,
    unit: &tracker::Unit,
    workspace: &Workspace,
    (in_session, at_gate): (RunCheck, RunCheck),
) -> Result<Outcome, Stop> {
    let ask = lane::Ask {
        may_run: vec![in_session],
        ..support::ask(&unit.body)
    };
    let Said::Done { candidate, .. } = cx.session(workspace, &ask)? else {
        return Ok(Outcome::Cant {
            why: String::from("not done"),
        });
    };
    Ok(
        match cx.check(workspace, &candidate, &[Check::Run(at_gate)])? {
            Verdict::Pass(checked) => Outcome::HandedBack {
                why: format!("checked {}", checked.commit()),
            },
            other => Outcome::Cant {
                why: format!("{other:?}"),
            },
        },
    )
}

fn greeting_built_writes(harness: &Harness, tracked_too: bool) {
    harness.check_does(BUILT_GREETING, move |spec| {
        let greeting = std::fs::read_to_string(spec.dir.join(GREETING)).unwrap();
        std::fs::create_dir_all(spec.dir.join("target")).unwrap();
        std::fs::write(spec.dir.join("target/built"), &greeting).unwrap();
        if tracked_too {
            std::fs::write(spec.dir.join("coverage.txt"), "92%").unwrap();
        }
        vec![exited(if greeting == "hello, world" { 0 } else { 1 })]
    });
}

fn session_that_checks(after: Vec<(String, String)>) -> SessionPlan {
    SessionPlan {
        writes: vec![
            (String::from(".gitignore"), String::from("target/\n")),
            (String::from("target/cache"), String::from("ignored")),
        ],
        runs_checks: vec![String::from("greeting")],
        writes_after_checks: after,
        ..SessionPlan::done("hello, world")
    }
}

fn worked(harness: &Harness) -> support::Capture {
    worked_by(harness, session_checks_then_gate)
}

fn worked_by(
    harness: &Harness,
    program: fn(&mut Cx<'_>, &tracker::Unit) -> Result<Outcome, Stop>,
) -> support::Capture {
    let claim = harness.claim("fix the greeting");
    worked_on(harness, &claim, program)
}

fn settled_on(
    harness: &Harness,
    claim: &tracker::Claim,
    program: fn(&mut Cx<'_>, &tracker::Unit) -> Result<Outcome, Stop>,
) -> (lane::Settled, support::Capture) {
    harness.os.on_stop(|_| Some(Observed::Absent));
    let mut store = harness.store();
    captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            program,
            claim,
        )
    })
}

fn worked_on(
    harness: &Harness,
    claim: &tracker::Claim,
    program: fn(&mut Cx<'_>, &tracker::Unit) -> Result<Outcome, Stop>,
) -> support::Capture {
    let (settled, capture) = settled_on(harness, claim, program);
    assert!(
        matches!(&settled.ended, Ok(Outcome::HandedBack { why }) if why.starts_with("checked")),
        "{settled:?}"
    );
    capture
}

fn reused_session_runs(harness: &Harness) -> Vec<Option<i64>> {
    harness
        .sql()
        .prepare("SELECT reused_session_run FROM check_run ORDER BY effect")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn session_said(harness: &Harness) -> String {
    let answers = harness.check_answers.lock().unwrap();
    assert_eq!(answers.len(), 1, "{answers:?}");
    answers[0].in_words()
}

#[test]
fn a_pass_the_session_saw_on_the_files_it_submits_is_taken_by_the_gate_without_running_again() {
    let harness = Harness::new();
    greeting_built_writes(&harness, false);
    harness.plan(session_that_checks(Vec::new()));
    let capture = worked(&harness);
    assert!(session_said(&harness).contains(lane::GATE_TAKES_THIS_PASS));
    assert_eq!(
        starts_of(&harness, BUILT_GREETING).len(),
        1,
        "the session's run, with ignored files beside it and written by it, covers the committed tree"
    );
    let reused = capture.named("check.reused");
    assert_eq!(reused.len(), 1);
    let session_run = harness
        .sql()
        .query_row("SELECT job FROM session_check_tree", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();
    assert_eq!(
        reused[0].get("from_session_run"),
        Some(&session_run.to_string())
    );
    assert_eq!(reused_session_runs(&harness), [Some(session_run)]);
    let conn = harness.sql();
    let gated: String = conn
        .query_row("SELECT commit_id FROM check_run", [], |row| row.get(0))
        .unwrap();
    let ran = lane::checks_ran(&conn, tracker::UnitId(1), 1, &gated).unwrap();
    let [check] = &ran[..] else {
        panic!("the gate judged that commit with one check: {ran:?}");
    };
    let run = check.run.as_ref().unwrap();
    assert!(check.passed && run.earlier && run.ended_at.is_some());
    assert_eq!(
        (run.job, run.output.file_name().unwrap().to_str()),
        (session_run, Some(&*format!("{session_run}.out"))),
        "the run named is the session's, since the gate started none"
    );
}

fn session_checks_with_submodules_then_gate(
    cx: &mut Cx<'_>,
    unit: &tracker::Unit,
) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    support::check_out_submodules(&workspace.path);
    let checks = (built_greeting(), built_greeting());
    session_runs_then_gate_runs_in(cx, unit, &workspace, checks)
}

fn with_submodules(ignore: Option<&str>) -> Harness {
    let harness = Harness::new();
    let pushed = harness.dir.path().join("pushed-from");
    let [origin, to] = [&harness.origin, &pushed].map(|path| path.to_str().unwrap());
    support::git(harness.dir.path(), &["clone", "-q", origin, to]);
    support::commit_nested_submodules(&pushed, harness.dir.path());
    if let Some(ignore) = ignore {
        let key = format!("submodule.{}.ignore", support::SUBMODULE);
        support::git(&pushed, &["config", "-f", ".gitmodules", &key, ignore]);
        support::git(&pushed, &["commit", "-q", "-a", "-m", "ignore edits"]);
    }
    support::git(&pushed, &["push", "-q", "origin", "HEAD:main"]);
    greeting_built_writes(&harness, false);
    harness
}

fn gate_takes_a_pass_with_submodules(
    program: fn(&mut Cx<'_>, &tracker::Unit) -> Result<Outcome, Stop>,
    edited: Option<String>,
) -> bool {
    let harness = with_submodules(None);
    let write = |file: &String, text: &str| (file.clone(), text.to_owned());
    let undone = edited.iter().map(|file| write(file, "one\n")).collect();
    let mut plan = session_that_checks(undone);
    plan.writes.extend(
        edited
            .iter()
            .map(|file| write(file, "an edit no commit holds")),
    );
    harness.plan(plan);
    let capture = worked_by(&harness, program);
    let taken = !capture.named("check.reused").is_empty();
    assert_eq!(
        starts_of(&harness, BUILT_GREETING).len(),
        if taken { 1 } else { 2 }
    );
    let gate_takes_it = session_said(&harness).contains(lane::GATE_TAKES_THIS_PASS);
    assert_eq!(
        gate_takes_it, taken,
        "the session is told what the gate does"
    );
    taken
}

#[test]
fn the_gate_takes_a_sessions_pass_whether_or_not_its_submodules_are_checked_out() {
    for program in [
        session_checks_then_gate,
        session_checks_with_submodules_then_gate,
    ] {
        assert!(gate_takes_a_pass_with_submodules(program, None));
    }
}

#[test]
fn the_gate_does_not_take_a_sessions_pass_that_ran_on_an_edited_submodule_even_once_the_edit_is_undone()
 {
    let edited = format!(
        "{}/{}",
        support::SUBMODULE_IN_IT,
        support::IN_EACH_SUBMODULE
    );
    assert!(!gate_takes_a_pass_with_submodules(
        session_checks_with_submodules_then_gate,
        Some(edited)
    ));
}

#[test]
fn the_gate_runs_nothing_beside_an_edit_in_a_submodule_and_names_it_whether_or_not_git_ignores_it()
{
    for (at, ignore) in [
        (support::SUBMODULE, None),
        (support::SUBMODULE_IN_IT, None),
        (support::SUBMODULE, Some("dirty")),
        (support::SUBMODULE, Some("all")),
        (support::SUBMODULE_IN_IT, Some("dirty")),
    ] {
        let harness = with_submodules(ignore);
        let mut plan = session_that_checks(Vec::new());
        plan.writes.push((
            format!("{at}/{}", support::IN_EACH_SUBMODULE),
            String::from("an edit no commit holds"),
        ));
        harness.plan(plan);
        let claim = harness.claim("fix the greeting");
        let (settled, _) = settled_on(&harness, &claim, session_checks_with_submodules_then_gate);
        assert!(
            matches!(&settled.ended, Ok(Outcome::Cant { why })
                if why.contains(lane::NOT_AT_CANDIDATE) && why.contains(at)),
            "{at} {ignore:?}: {settled:?}"
        );
        assert_eq!(starts_of(&harness, BUILT_GREETING).len(), 1);
        let passes: i64 = harness
            .sql()
            .query_row(
                "SELECT count(*) FROM check_run WHERE verdict = 'pass'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(passes, 0, "{at} {ignore:?}");
    }
}

#[test]
fn a_gate_steps_pass_answers_a_session_only_with_the_same_submodules_checked_out() {
    let programs: [lane::Program; 2] = [
        session_checks_then_gate,
        session_checks_with_submodules_then_gate,
    ];
    for (at_gate, gate_program) in programs.into_iter().enumerate() {
        for (in_session, session_program) in programs.into_iter().enumerate() {
            let harness = with_submodules(None);
            harness.plan(SessionPlan {
                runs_checks: Vec::new(),
                ..session_that_checks(Vec::new())
            });
            worked_on(&harness, &harness.claim("judged earlier"), gate_program);
            assert_eq!(starts_of(&harness, BUILT_GREETING).len(), 1);

            harness.plan(session_that_checks(Vec::new()));
            worked_on(&harness, &harness.claim("asks later"), session_program);
            let answers = harness.check_answers.lock().unwrap();
            let expected = if at_gate == in_session {
                "already_passed"
            } else {
                "pass"
            };
            assert_eq!(
                answers[0].verdict(),
                expected,
                "checked out at the gate {at_gate}, in the session {in_session}"
            );
        }
    }
}

#[test]
fn the_gate_starts_no_more_git_commands_for_a_repository_without_submodules() {
    let harness = Harness::new();
    let capture = with_candidate(&harness, |cx, workspace, candidate| {
        let (verdict, capture) =
            captured(|| cx.check(workspace, candidate, &greeting_checks()).unwrap());
        assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
        capture
    });
    let mut ran: Vec<String> = capture
        .named("git.run")
        .into_iter()
        .map(|fields| fields["args"].split(' ').next().unwrap().to_owned())
        .collect();
    ran.sort_unstable();
    assert_eq!(
        ran,
        [
            "clean",
            "fetch",
            "reflog",
            "reset",
            "rev-list",
            "rev-parse",
            "rev-parse",
            "rev-parse",
            "rev-parse",
            "rev-parse",
            "status"
        ]
    );
}

#[test]
fn an_edit_after_the_sessions_run_makes_the_gate_run_the_check_again() {
    let harness = Harness::new();
    greeting_built_writes(&harness, false);
    harness.plan(session_that_checks(vec![(
        String::from("notes.txt"),
        String::from("one more thing"),
    )]));
    let capture = worked(&harness);
    assert_eq!(starts_of(&harness, BUILT_GREETING).len(), 2);
    assert!(capture.named("check.reused").is_empty());
    assert_eq!(reused_session_runs(&harness), [None]);
}

#[test]
fn a_run_that_changed_a_tracked_file_is_not_taken_by_the_gate() {
    let harness = Harness::new();
    greeting_built_writes(&harness, true);
    harness.plan(session_that_checks(Vec::new()));
    let capture = worked(&harness);
    let said = session_said(&harness);
    assert!(!said.contains(lane::GATE_TAKES_THIS_PASS), "{said}");
    assert!(said.contains("the gate runs it again"), "{said}");
    assert_eq!(starts_of(&harness, BUILT_GREETING).len(), 2);
    assert!(capture.named("check.reused").is_empty());
}

#[test]
fn a_session_pass_under_a_longer_time_limit_than_the_gates_is_not_taken() {
    let harness = Harness::new();
    greeting_built_writes(&harness, false);
    harness.plan(session_that_checks(Vec::new()));
    let capture = worked_by(&harness, |cx, unit| {
        let longer = RunCheck {
            time_limit: SignedDuration::from_mins(30),
            ..built_greeting()
        };
        session_runs_then_gate_runs(cx, unit, longer, built_greeting())
    });
    assert_eq!(starts_of(&harness, BUILT_GREETING).len(), 2);
    assert!(capture.named("check.reused").is_empty());
}

#[test]
fn a_session_pass_of_the_same_check_name_under_another_command_is_not_taken() {
    const OTHER_COMMAND: &str = "greeting-glanced-at";
    let harness = Harness::new();
    greeting_built_writes(&harness, false);
    harness.check_ends(OTHER_COMMAND, vec![exited(0)]);
    harness.plan(session_that_checks(Vec::new()));
    let capture = worked_by(&harness, |cx, unit| {
        let other = run_check("greeting", OTHER_COMMAND);
        session_runs_then_gate_runs(cx, unit, other, built_greeting())
    });
    assert!(session_said(&harness).contains(lane::GATE_TAKES_THIS_PASS));
    assert_eq!(starts_of(&harness, OTHER_COMMAND).len(), 1);
    assert_eq!(starts_of(&harness, BUILT_GREETING).len(), 1);
    assert!(capture.named("check.reused").is_empty());
    assert_eq!(reused_session_runs(&harness), [None]);
}

const GATE_CAP: u64 = 1 << 20;

fn gate_takes_a_session_pass_from(
    program: fn(&mut Cx<'_>, &tracker::Unit) -> Result<Outcome, Stop>,
) -> bool {
    let harness = Harness::new();
    greeting_built_writes(&harness, false);
    harness.plan(session_that_checks(Vec::new()));
    let capture = worked_by(&harness, program);
    let taken = !capture.named("check.reused").is_empty();
    assert_eq!(
        starts_of(&harness, BUILT_GREETING).len(),
        if taken { 1 } else { 2 }
    );
    assert_eq!(reused_session_runs(&harness)[0].is_some(), taken);
    taken
}

#[test]
fn a_session_pass_under_a_larger_memory_cap_than_the_gates_is_not_taken() {
    assert!(!gate_takes_a_session_pass_from(|cx, unit| {
        let larger = built_greeting_capped_at(Some(GATE_CAP + 1));
        session_runs_then_gate_runs(cx, unit, larger, built_greeting_capped_at(Some(GATE_CAP)))
    }));
}

#[test]
fn a_session_pass_under_no_memory_cap_is_not_taken_by_a_gate_with_one() {
    assert!(!gate_takes_a_session_pass_from(|cx, unit| {
        let uncapped = built_greeting_capped_at(None);
        session_runs_then_gate_runs(cx, unit, uncapped, built_greeting_capped_at(Some(GATE_CAP)))
    }));
}

#[test]
fn a_session_pass_under_a_memory_cap_equal_to_the_gates_is_taken() {
    assert!(gate_takes_a_session_pass_from(|cx, unit| {
        let equal = built_greeting_capped_at(Some(GATE_CAP));
        session_runs_then_gate_runs(cx, unit, equal, built_greeting_capped_at(Some(GATE_CAP)))
    }));
}

#[test]
fn a_session_pass_under_a_smaller_memory_cap_than_the_gates_is_taken() {
    assert!(gate_takes_a_session_pass_from(|cx, unit| {
        let smaller = built_greeting_capped_at(Some(GATE_CAP - 1));
        session_runs_then_gate_runs(cx, unit, smaller, built_greeting_capped_at(Some(GATE_CAP)))
    }));
}

#[test]
fn a_session_pass_of_another_unit_on_an_identical_tree_is_not_taken() {
    let harness = Harness::new();
    greeting_built_writes(&harness, false);
    let first = harness.claim("fix the greeting");
    let second = harness.claim("fix the greeting again");
    assert_ne!(first.unit.id, second.unit.id);
    harness.plan(session_that_checks(Vec::new()));
    worked_on(&harness, &first, session_checks_then_gate);
    assert_eq!(starts_of(&harness, BUILT_GREETING).len(), 1);
    harness.plan(SessionPlan {
        runs_checks: Vec::new(),
        ..session_that_checks(Vec::new())
    });
    let capture = worked_on(&harness, &second, session_checks_then_gate);
    let tree_of = |claim: &tracker::Claim| {
        let tree = format!("{}^{{tree}}", harness.branch(claim.unit.id.0));
        support::git(&harness.root, &["rev-parse", &tree])
    };
    assert_eq!(tree_of(&first), tree_of(&second));
    assert_eq!(starts_of(&harness, BUILT_GREETING).len(), 2);
    assert!(capture.named("check.reused").is_empty());
}

#[test]
fn a_steps_pass_on_the_same_commit_under_another_command_is_not_read_back() {
    let harness = Harness::new();
    harness.check_ends("stricter-greeting", vec![exited(1)]);
    let ((first, second), capture) = captured(|| {
        with_candidate(&harness, |cx, workspace, candidate| {
            let first = cx.check(workspace, candidate, &greeting_checks()).unwrap();
            let stricter = [check("greeting", "stricter-greeting")];
            let second = cx.check(workspace, candidate, &stricter).unwrap();
            (first, second)
        })
    });
    assert!(matches!(first, Verdict::Pass(_)), "{first:?}");
    assert!(matches!(second, Verdict::Fail(_)), "{second:?}");
    assert_eq!(starts_of(&harness, "stricter-greeting").len(), 1);
    assert!(capture.named("check.reused").is_empty());
}

#[test]
fn a_gate_that_must_run_tests_gives_no_verdict_when_none_ran_though_it_passed_unmarked_before() {
    let keyed = Keyed::reads(["greeting.txt"]).unwrap();
    for keyed in [None, Some(keyed)] {
        let harness = Harness::new();
        harness.check_does("suite", |spec| {
            std::fs::write(
                &spec.output,
                "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored\n",
            )
            .unwrap();
            vec![exited(0)]
        });
        with_candidate(&harness, |cx, workspace, candidate| {
            let mut checked = |must_run_tests| {
                let suite = RunCheck {
                    must_run_tests,
                    keyed: keyed.clone(),
                    ..run_check("suite", "suite")
                };
                cx.check(workspace, candidate, &[Check::Run(suite)])
                    .unwrap()
            };
            let unmarked = checked(MustRunTests::OnATarget);
            assert!(matches!(unmarked, Verdict::Pass(_)), "{unmarked:?}");
            let none_ran = Verdict::NoVerdict {
                check: String::from("suite"),
                why: String::from(NO_TEST_RAN),
            };
            assert_eq!(checked(MustRunTests::Always), none_ran);
        });
        assert_eq!(
            starts_of(&harness, "suite").len(),
            2,
            "running it again on the same files would find no test either"
        );
    }
}
