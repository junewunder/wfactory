#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::SignedDuration;
use lane::{Clock, Cx, Outcome, Said, Settle, Stop, Submitted, Verdict, Workspace};
use machines::unit::State;
use os::Observed;
use support::{
    GREETING, Harness, SessionPlan, ask, captured, effects, exited, fix_and_check,
    fix_and_hand_back, git, greeting_checks, starts_of,
};
use tracker::{Tracker, Unit};

#[test]
fn a_settle_that_could_not_be_written_leaves_the_work_tree_and_the_session_as_they_were() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done("hello, world")
    });
    let db = harness.db.clone();
    let move_to = move |version: i64| {
        rusqlite::Connection::open(&db)
            .unwrap()
            .pragma_update(None, "user_version", version)
            .unwrap();
    };
    let moves = move_to.clone();
    harness
        .clock
        .on_sleep(move |_| moves(store::SCHEMA_VERSION + 1));
    let mut store =
        store::Store::open_reporting_moves(&harness.db, uuid::Uuid::from_u128(support::STORE_ID))
            .unwrap();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_check,
        &claim,
    );
    harness.clock.clear_on_sleep();
    let not_written = settled.wrote.as_ref().unwrap_err().to_string();
    assert!(
        not_written.contains("moved to schema version"),
        "{not_written}"
    );
    assert!(
        matches!(settled.settle, Settle::Release { .. }),
        "{settled:?}"
    );
    move_to(store::SCHEMA_VERSION);
    let tree = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    assert!(
        tree.join(GREETING).exists(),
        "{} was removed",
        tree.display()
    );
    assert!(
        !support::git(&harness.root, &["branch", "--list", &harness.branch(1)]).is_empty(),
        "the unit's branch is kept"
    );
    let unit = harness.unit(&claim);
    assert_eq!(
        (unit.state, unit.attempt),
        (State::Claimed, claim.attempt),
        "the release was not written, so the unit is still claimed"
    );
}

#[test]
fn a_release_refused_by_an_ordinary_store_error_leaves_the_work_tree_branch_and_claim() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness
        .sql()
        .execute_batch(
            "CREATE TRIGGER refuse_the_release BEFORE UPDATE OF state ON unit WHEN NEW.state = 'queued'
             BEGIN SELECT RAISE(ABORT, 'this test refuses the release'); END;",
        )
        .unwrap();
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        support::fix_and_hand_back,
        &claim,
    );
    assert!(
        matches!(settled.settle, Settle::Release { .. }),
        "{settled:?}"
    );
    let not_written = settled.wrote.as_ref().unwrap_err().to_string();
    assert!(
        not_written.contains("this test refuses the release"),
        "{not_written}"
    );
    let tree = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    assert!(
        tree.join(GREETING).exists(),
        "{} was removed",
        tree.display()
    );
    assert!(
        !support::git(&harness.root, &["branch", "--list", &harness.branch(1)]).is_empty(),
        "the unit's branch is kept"
    );
    assert_eq!(harness.unit(&claim).state, State::Claimed);
}

#[test]
fn a_unit_whose_tree_is_deleted_under_its_session_is_handed_back_and_starts_again_from_its_branch()
{
    let harness = Harness::new();
    let first = harness.claim("fix the greeting");
    let run = |claim, program| {
        let mut store = harness.store();
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            program,
            claim,
        )
    };
    harness.plan(SessionPlan::done("hello, world"));
    run(&first, fix_and_hand_back);
    let committed = git(&harness.root, &["rev-parse", &harness.branch(1)]);

    let second = harness.claim_next("lane-2");
    harness.sessions_know_their_unit(|_, spec| {
        std::fs::write(spec.dir.join("half.txt"), "half").unwrap();
        std::fs::remove_dir_all(&spec.dir).unwrap();
        SessionPlan::says(Submitted::Done, "wrote half")
    });
    let settled = run(&second, fix_and_hand_back);
    assert!(
        matches!(settled.settle, Settle::Release { .. }),
        "{settled:?}"
    );
    assert_eq!(harness.unit(&second).state, State::Queued);
    let tree = |attempt| lane::work_tree(&harness.state_dir, second.unit.id, attempt);
    assert!(!tree(2).exists());

    let third = harness.claim_next("lane-3");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let workspace = Cx::new(&mut setup, &third).workspace().unwrap();
    assert_eq!((workspace.path, workspace.head), (tree(3), committed));
    assert!(!tree(3).join("half.txt").exists());
    let registered = git(&harness.root, &["worktree", "list", "--porcelain"]);
    assert!(!registered.contains("prunable"), "{registered}");
}

#[test]
fn a_session_then_a_passing_check_lands_the_sessions_edit_as_wf() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            fix_and_check,
            &claim,
        )
    });
    let Ok(Outcome::Landed(landed)) = &settled.ended else {
        panic!("{settled:?}");
    };
    let commit = &landed.commit().to_owned();
    assert_eq!(
        settled.settle,
        Settle::Finish {
            note: format!("landed {commit}"),
            value: None,
        }
    );
    assert_eq!(harness.unit(&claim).state, State::Done);
    assert_eq!(
        support::git(
            &harness.root,
            &["log", "-1", "--format=%an <%ae>%n%s", commit]
        ),
        "wf <wf@localhost>\nunit 1: fix the greeting"
    );
    assert_eq!(
        support::git(&harness.root, &["show", &format!("{commit}:{GREETING}")]),
        "hello, world"
    );
    assert_eq!(support::remote_head(&harness), *commit);
    assert!(
        support::git(&harness.root, &["branch", "--list", &harness.branch(1)]).is_empty(),
        "the landed unit's branch is deleted"
    );
    assert_eq!(
        effects(&harness),
        vec![
            (1, 0, String::from("workspace"), true),
            (1, 1, String::from("session"), true),
            (1, 2, String::from("check"), true),
            (1, 3, String::from("rebase"), true),
            (1, 4, String::from("push"), true),
        ]
    );
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 1);
    let session = &sessions[0];
    let work_tree = harness.state_dir.join("work").join("unit-1-a1");
    assert_eq!(session.dir, work_tree);
    assert_eq!(session.env["WF_UNIT"], "1");
    assert_eq!(session.env["WF_ATTEMPT"], "1");
    assert_eq!(session.env["WF_EFFECT"], "2");
    assert_eq!(session.env["PATH"], "/usr/bin");
    assert_eq!(session.env["WF_SUBMIT"], "/opt/wf/bin/wf submit");
    let prompt_file = std::path::PathBuf::from(&session.env["WF_PROMPT_FILE"]);
    assert_eq!(
        prompt_file,
        harness.state_dir.join("prompts").join("t1.a1.s1.txt")
    );
    assert_eq!(
        std::fs::read_to_string(&prompt_file).unwrap(),
        *session.command.last().unwrap()
    );
    assert_eq!(
        session.env["WF_STATE_DIR"],
        harness.state_dir.display().to_string()
    );
    assert!(
        session
            .command
            .last()
            .unwrap()
            .starts_with("Make the greeting say hello, world.\n\n---\n"),
        "{:?}",
        session.command
    );
    assert!(
        session
            .command
            .contains(&String::from("Bash(/opt/wf/bin/wf submit:*)"))
    );
    let checks = starts_of(&harness, "check-greeting");
    assert_eq!(checks.len(), 1);
    assert!(!work_tree.exists());
    let tags: Vec<Option<String>> = harness
        .sql()
        .prepare("SELECT tag FROM job ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        tags,
        vec![
            Some(String::from("t1.a1.s1")),
            Some(String::from("t1.a1.s2"))
        ]
    );
    let ended = capture.named("session.ended");
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["said"], "done");
    assert_eq!(ended[0]["cost_micro_usd"], "250000");
    assert_eq!(ended[0]["turns"], "3");
    assert_eq!(ended[0]["tool_calls"], "2");
    assert_eq!(ended[0]["workspace"], work_tree.display().to_string());
    assert_eq!(
        ended[0]["submit"], "/opt/wf/bin/wf submit",
        "the session's end names the submit command its prompt told it to run, so report tools can tell that call apart"
    );
    let tools = capture.named("session.tool");
    assert_eq!(tools[1]["tool"], "Bash");
    assert_eq!(tools[1]["input"], "wf submit --outcome done");
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool["job"].clone())
            .collect::<Vec<_>>(),
        [ended[0]["job"].clone(), ended[0]["job"].clone()],
        "each tool call names the session's job, so two sessions in one attempt stay apart"
    );
    assert_eq!(capture.named("step.started").len(), 5);
    assert_eq!(capture.named("step.finished").len(), 5);
    let land = capture.named("land.ended");
    assert_eq!(land.len(), 1);
    assert_eq!(land[0]["landed"], "true");
    assert_eq!(land[0]["rounds"], "1");
    assert_eq!(capture.named("check.ended")[0]["verdict"], "pass");
    let run_ended = capture.named("run.ended");
    assert_eq!(run_ended.len(), 1);
    assert_eq!(run_ended[0]["outcome"], "landed");
}

fn land_and_then(
    cx: &mut Cx<'_>,
    unit: &Unit,
    after: impl FnOnce(&Workspace),
) -> Result<Outcome, Stop> {
    match support::fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => {
            let landed = cx.land(&workspace, checked, &[])?;
            after(&workspace);
            Ok(support::outcome_of_land(landed))
        }
        Err(outcome) => Ok(outcome),
    }
}

fn land_and_lose_the_branch(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    land_and_then(cx, unit, |workspace| {
        git(&workspace.path, &["switch", "-q", "--detach"]);
        git(&workspace.path, &["branch", "-q", "-D", &workspace.branch]);
    })
}

fn land_and_check_the_branch_out_elsewhere(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    land_and_then(cx, unit, |workspace| {
        let elsewhere = workspace.path.with_file_name("elsewhere");
        let elsewhere = elsewhere.to_str().unwrap();
        git(
            &workspace.path,
            &["worktree", "add", "-q", "-f", elsewhere, &workspace.branch],
        );
    })
}

fn branches_kept_after_landing(program: lane::Program) -> (Vec<support::Fields>, String) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            program,
            &claim,
        )
    });
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    let tree = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    assert!(!tree.exists(), "{} was kept", tree.display());
    let listed = git(&harness.root, &["branch", "--list", &harness.branch(1)]);
    (capture.named("run.branch_kept"), listed)
}

#[test]
fn a_landed_units_branch_that_is_already_gone_is_not_logged_as_kept() {
    let (kept, listed) = branches_kept_after_landing(land_and_lose_the_branch);
    assert_eq!(listed, "");
    assert!(kept.is_empty(), "{kept:?}");
}

#[test]
fn a_landed_units_branch_git_refuses_to_delete_is_logged_as_kept_with_gits_reason() {
    let (kept, listed) = branches_kept_after_landing(land_and_check_the_branch_out_elsewhere);
    assert_ne!(listed, "", "the branch is still there");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["unit"], "1");
    assert!(kept[0]["why"].contains("branch -q -D"), "{kept:?}");
    assert!(kept[0]["why"].contains("elsewhere"), "{kept:?}");
}

fn fix_until_green(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut prompt = unit.body.clone();
    for _ in 0..2 {
        let Said::Done { candidate, .. } = cx.session(&workspace, &ask(&prompt))? else {
            return Ok(Outcome::HandedBack {
                why: String::from("no candidate"),
            });
        };
        match cx.check(&workspace, &candidate, &greeting_checks())? {
            Verdict::Pass(checked) => {
                return Ok(support::outcome_of_land(cx.land(
                    &workspace,
                    checked,
                    &[],
                )?));
            }
            Verdict::Fail(findings) => {
                prompt = format!(
                    "{}\n\nThe check {} failed:\n{}",
                    unit.body,
                    findings.check,
                    findings.output()
                );
            }
            Verdict::NoVerdict { why, .. } => return Ok(Outcome::Cant { why }),
        }
    }
    Ok(Outcome::HandedBack {
        why: String::from("still red"),
    })
}

#[test]
fn a_failing_check_feeds_its_findings_to_a_second_session_in_the_same_attempt() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello world"));
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_until_green,
        &claim,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed { .. })),
        "{settled:?}"
    );
    let kinds: Vec<String> = effects(&harness).into_iter().map(|row| row.2).collect();
    assert_eq!(
        kinds,
        [
            "workspace",
            "session",
            "check",
            "session",
            "check",
            "rebase",
            "push"
        ]
    );
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 2);
    assert!(
        sessions[1].command.last().unwrap().contains(
            "The check greeting failed:\nexpected \"hello, world\", found \"hello world\"\n"
        ),
        "{}",
        sessions[1].command.last().unwrap()
    );
    assert_eq!(
        support::git(&harness.origin, &["rev-list", "--count", "main"]),
        "3"
    );
}

const MOST_SHOWN: usize = 4000;

fn told_twice_of_its_tests(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut prompt = unit.body.clone();
    let mut told = String::new();
    for _ in 0..2 {
        let Said::Done { candidate, .. } = cx.session(&workspace, &ask(&prompt))? else {
            panic!("not done");
        };
        let checks = [support::check("tests", "tests")];
        let Verdict::Fail(findings) = cx.check(&workspace, &candidate, &checks)? else {
            panic!("not failed");
        };
        assert!(findings.output().len() <= MOST_SHOWN);
        told = findings.to_string();
        prompt = format!("{}\n\n{told}", unit.body);
    }
    Ok(Outcome::HandedBack { why: told })
}

fn stops_once_checked(cx: &mut Cx<'_>, unit: &Unit) {
    let workspace = cx.workspace().unwrap();
    let said = cx.session(&workspace, &ask(&unit.body)).unwrap();
    let Said::Done { candidate, .. } = said else {
        panic!("not done: {said:?}");
    };
    let checks = [support::check("tests", "tests")];
    let verdict = cx.check(&workspace, &candidate, &checks).unwrap();
    assert!(matches!(verdict, Verdict::Fail(_)), "{verdict:?}");
}

fn with_its_tests_failed_once() -> (Harness, tracker::Claim) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_does("tests", support::fails_then_talks_for_50_kb);
    harness.plan(SessionPlan::done("hello world"));
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    stops_once_checked(&mut Cx::new(&mut setup, &claim), &claim.unit);
    drop(setup);
    let output = &starts_of(&harness, "tests")[0].output;
    std::fs::remove_file(output).unwrap();
    (harness, claim)
}

fn second_prompt_and_the_same_end_replayed(harness: &Harness, claim: &tracker::Claim) -> String {
    let mut store = harness.store();
    let mut goes_on = || {
        let mut setup = harness.setup(&mut store, &harness.worker);
        told_twice_of_its_tests(&mut Cx::new(&mut setup, claim), &claim.unit).unwrap()
    };
    let ended = goes_on();
    let starts = harness.os.starts().len();
    for test_run in starts_of(harness, "tests").iter().skip(1) {
        std::fs::remove_file(&test_run.output).unwrap();
    }
    assert_eq!(goes_on(), ended, "the replay ends as the run did");
    assert_eq!(harness.os.starts().len(), starts);
    let sessions = starts_of(harness, "claude");
    assert_eq!(sessions.len(), 2);
    support::prompt_of(&sessions[1])
}

#[test]
fn the_next_session_reads_the_recorded_failure_though_50_kb_follow_it_and_the_output_is_gone() {
    let (harness, claim) = with_its_tests_failed_once();
    let prompt = second_prompt_and_the_same_end_replayed(&harness, &claim);
    for shown in support::FAILED_THEN_TALKED {
        assert!(prompt.contains(shown), "{shown} is missing from {prompt}");
    }
    assert!(
        prompt.contains("The output ends:\n") && prompt.contains("5998 and more\n5999 and more\n"),
        "{prompt}"
    );
}

#[test]
fn a_failed_check_an_earlier_build_recorded_replays_with_the_end_of_its_output_alone() {
    let (harness, claim) = with_its_tests_failed_once();
    assert_eq!(
        support::journaled_without(&harness, lane::CHECK_STEP, "$.what_failed"),
        1
    );
    let prompt = second_prompt_and_the_same_end_replayed(&harness, &claim);
    let output = support::and_more(0..6_000);
    let tail = &output[output.len() - MOST_SHOWN..];
    assert!(
        prompt.contains(&format!(
            "the check tests failed (exit 1):\n{}",
            tail.trim_end()
        )),
        "{prompt}"
    );
    assert!(!prompt.contains("The output ends:"), "{prompt}");
}

#[test]
fn a_finished_run_replays_from_its_journal_without_starting_or_committing_anything() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let first = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_check,
        &claim,
    );
    let starts = harness.os.starts().len();
    let remote = support::remote_head(&harness);
    let mut setup = harness.setup(&mut store, &harness.worker);
    let (again, capture) = captured(|| {
        let mut cx = Cx::new(&mut setup, &claim);
        fix_and_check(&mut cx, &claim.unit)
    });
    assert_eq!(again.unwrap(), first.ended.unwrap());
    assert_eq!(harness.os.starts().len(), starts);
    assert_eq!(support::remote_head(&harness), remote);
    assert!(capture.named("git.run").is_empty());
    assert!(!harness.state_dir.join("work").join("unit-1-a1").exists());
    let replayed: Vec<String> = capture
        .named("step.replayed")
        .into_iter()
        .map(|fields| fields["kind"].clone())
        .collect();
    assert_eq!(
        replayed,
        ["workspace", "session", "check", "rebase", "push"]
    );
    assert!(capture.named("step.started").is_empty());
}

fn session_only(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.session(&workspace, &ask(&unit.body))?;
    Ok(Outcome::HandedBack {
        why: String::from("stopped early"),
    })
}

fn session_with_another_prompt(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.session(&workspace, &ask("Something else entirely."))?;
    Ok(Outcome::HandedBack {
        why: String::from("unreached"),
    })
}

#[test]
fn a_program_whose_second_step_differs_from_the_journal_diverges_and_is_escalated() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        session_only(&mut cx, &claim.unit).unwrap();
    }
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        session_with_another_prompt,
        &claim,
    );
    let Err(Stop::Diverged {
        seq,
        journal,
        program,
        hint,
        ..
    }) = &settled.ended
    else {
        panic!("{settled:?}");
    };
    assert_eq!(*seq, 1);
    assert_eq!(hint, "", "a changed prompt is not blamed on may_run");
    assert!(
        journal.starts_with("session with prompt = \"Make the greeting"),
        "{journal}"
    );
    assert!(
        program.starts_with("session with prompt = \"Something else"),
        "{program}"
    );
    let reason = format!(
        "the program diverged from its journal: {}",
        settled.ended.as_ref().unwrap_err()
    );
    assert_eq!(
        settled.settle,
        Settle::Escalate {
            reason: reason.clone()
        }
    );
    let (unit, transitions) = Tracker::new(&mut harness.store())
        .show(claim.unit.id)
        .unwrap();
    assert_eq!(unit.state, State::Stuck);
    assert_eq!(transitions.last().unwrap().note, reason);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn a_claim_taken_while_its_session_runs_stops_the_job_and_writes_nothing() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::ends(vec![os::Observed::Running {
        pid: 7,
        memory_in_use: None,
    }]));
    harness.os.on_stop(|_| Some(os::Observed::Absent));
    let stolen = Arc::new(AtomicBool::new(false));
    let clock = Arc::downgrade(&harness.clock);
    let db = harness.db.clone();
    let state_dir = harness.state_dir.clone();
    let os = harness.os.clone();
    let once = stolen.clone();
    harness.clock.on_sleep(move |_| {
        if once.swap(true, Ordering::SeqCst) {
            return;
        }
        let clock = clock.upgrade().unwrap();
        clock.advance(SignedDuration::from_mins(31));
        let mut store = store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        lane::expire_claims_of_gone_holders(
            &mut store,
            &state_dir,
            tracker::DEFAULT_MAX_ATTEMPTS,
            clock.now(),
        )
        .unwrap();
        let mut jobs = jobs::Jobs::new(&mut store, &*os);
        for job in jobs.list(None).unwrap() {
            jobs.stop(job.id, "thief", lane::CLAIM_NOT_LIVE, clock.now())
                .unwrap();
        }
        jobs.observe_all(clock.now()).unwrap();
        drop(jobs);
        Tracker::new(&mut store)
            .claim("thief", support::TTL, clock.now())
            .unwrap()
            .unwrap();
    });
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_check,
        &claim,
    );
    assert!(stolen.load(Ordering::SeqCst));
    assert!(matches!(settled.ended, Err(Stop::ClaimLost)), "{settled:?}");
    assert_eq!(settled.settle, Settle::Nothing);
    assert!(matches!(settled.wrote, Ok(None)));
    assert!(settled.claim_lost());
    let session = &starts_of(&harness, "claude")[0];
    assert_eq!(harness.os.stops(), vec![session.name.clone()]);
    let (unit, transitions) = Tracker::new(&mut harness.store())
        .show(claim.unit.id)
        .unwrap();
    assert_eq!((unit.attempt, unit.holder.as_deref()), (2, Some("thief")));
    let last = transitions.last().unwrap();
    assert_eq!((last.actor.as_str(), last.attempt), ("thief", 2));
    assert!(
        transitions
            .iter()
            .all(|row| row.actor != "lane" || row.attempt == 1)
    );
    assert_eq!(
        transitions.iter().filter(|row| row.actor == "lane").count(),
        1
    );
    assert!(harness.state_dir.join("work").join("unit-1-a1").is_dir());
    assert_eq!(
        effects(&harness),
        vec![
            (1, 0, String::from("workspace"), true),
            (1, 1, String::from("session"), false),
        ]
    );
}

#[test]
fn a_claim_lost_between_steps_stops_the_next_step_before_it_writes() {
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
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.claim_next("thief");
    let refused = cx.check(&workspace, &candidate, &greeting_checks());
    assert!(matches!(refused, Err(Stop::ClaimLost)), "{refused:?}");
    assert!(starts_of(&harness, "check-greeting").is_empty());
    assert_eq!(effects(&harness).len(), 2);
}

#[test]
fn a_session_longer_than_half_the_lease_renews_it_and_keeps_the_claim() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut running = vec![
        os::Observed::Running {
            pid: 7,
            memory_in_use: None
        };
        20
    ];
    running.push(exited(0));
    harness.plan(SessionPlan {
        then: running,
        ..SessionPlan::done("hello, world")
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    let settled = lane::run(&mut setup, long_session, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    let (unit, transitions) = Tracker::new(&mut harness.store())
        .show(claim.unit.id)
        .unwrap();
    assert_eq!(unit.state, State::Queued);
    let renewals: Vec<_> = transitions
        .iter()
        .filter(|row| row.event == machines::unit::Event::Renew)
        .collect();
    assert!(!renewals.is_empty());
    assert!(
        renewals
            .iter()
            .all(|row| row.actor == "lane" && row.attempt == 1)
    );
    assert_eq!(transitions.last().unwrap().attempt, 1);
}

fn long_session(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut long = ask(&unit.body);
    long.time_limit = SignedDuration::from_hours(1);
    let said = cx.session(&workspace, &long)?;
    Ok(Outcome::HandedBack {
        why: said.name().to_owned(),
    })
}
