#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Clock, Handing, Outcome, Settle, Submitted};
use machines::unit::State;
use os::Observed;
use support::{
    Answer, CRASH, Checkout, Harness, exited, fix_and_hand_off, git, quiet_crashes, ref_of,
    starts_of,
};
use tracker::Tracker;

const PASSED: &str = "its slow gate passed";

fn add(harness: &Harness) -> tracker::UnitId {
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap()
}

#[test]
fn the_owners_session_works_in_the_units_own_tree_and_the_gate_judges_its_commit() {
    let harness = Harness::new();
    let id = add(&harness);
    let claim = harness.take(id);
    let taken = harness.owners_session();
    let before = Checkout::dirtied(&taken.checkout);
    harness.session_answers(
        &taken,
        vec![
            Answer::Writes("hello, world"),
            Answer::Says(Submitted::Done),
        ],
    );
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.taken_by = Some(taken.clone());
    let settled = lane::run(&mut setup, fix_and_hand_off, &claim);
    let Ok(Outcome::HandedOff(handed)) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert!(matches!(settled.settle, Settle::HandedOff { .. }));
    let session_head = ref_of(&harness, &format!("refs/heads/{}", harness.branch(1))).unwrap();
    assert_eq!(handed.commit(), session_head);
    assert_eq!(
        ref_of(&harness, &lane::candidate_ref(id, 1)).as_deref(),
        Some(session_head.as_str())
    );
    assert_eq!(
        git(
            &harness.root,
            &["show", &format!("{session_head}:greeting.txt")]
        ),
        "hello, world"
    );
    before.unchanged();
    assert!(!lane::work_tree(&harness.state_dir, id, 1).exists());
    assert_eq!(
        harness
            .os
            .starts()
            .iter()
            .filter(|spec| spec.command[0] == "claude")
            .count(),
        0,
        "the session step launched nothing"
    );
    let Handing::Running { .. } = taken.handover.now() else {
        panic!("{:?}", taken.handover.now());
    };
    let unit = harness.unit(&claim);
    assert_eq!(unit.state, State::ReadyToLand);
    let recorded: String = harness
        .sql()
        .query_row(
            "SELECT result FROM effect WHERE kind = 'session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let recorded: serde_json::Value = serde_json::from_str(&recorded).unwrap();
    assert_eq!(recorded["session"], "claude-test");
    assert_eq!(recorded["thread"], "test");
    assert!(recorded.get("job").is_none(), "{recorded}");
}

#[test]
fn a_session_that_cannot_do_the_unit_leaves_its_tree_alone() {
    let harness = Harness::new();
    let id = add(&harness);
    let claim = harness.take(id);
    let taken = harness.owners_session();
    let before = Checkout::dirtied(&taken.checkout);
    harness.session_answers(&taken, vec![Answer::Says(Submitted::Cant)]);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.taken_by = Some(taken.clone());
    let settled = lane::run(&mut setup, fix_and_hand_off, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Cant { .. })),
        "{settled:?}"
    );
    assert_eq!(harness.unit(&claim).state, State::Stuck);
    before.unchanged();
}

fn hands_back_after_its_session(
    cx: &mut lane::Cx<'_>,
    unit: &tracker::Unit,
) -> Result<Outcome, lane::Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &support::ask(&unit.body))?;
    Ok(Outcome::HandedBack {
        why: format!("{said:?}"),
    })
}

#[test]
fn a_take_resumed_after_the_server_restarted_keeps_the_saved_work_and_never_touches_the_owners_checkout()
 {
    let harness = Harness::new();
    let id = add(&harness);
    let claim = harness.take(id);
    let taken = harness.owners_session();
    let before = Checkout::dirtied(&taken.checkout);
    let tree = lane::work_tree(&harness.state_dir, id, 1);
    {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.taken_by = Some(taken.clone());
        let mut cx = lane::Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        assert_eq!(workspace.path, tree);
    }
    std::fs::write(tree.join(support::GREETING), "hello, world").unwrap();
    git(
        &tree,
        &["commit", "-q", "-a", "-m", "saved before the restart"],
    );
    let saved = git(&tree, &["rev-parse", "HEAD"]);
    before.unchanged();
    let taken = lane::TakenBy {
        handover: std::sync::Arc::new(lane::Handover::new()),
        ..taken
    };
    harness.session_answers(&taken, vec![Answer::Says(Submitted::Done)]);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.taken_by = Some(taken.clone());
    let settled = lane::run(&mut setup, fix_and_hand_off, &claim);
    let Ok(Outcome::HandedOff(handed)) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!(handed.commit(), saved);
    before.unchanged();
}

#[test]
fn a_take_refuses_when_the_owners_checkout_is_on_the_units_branch_and_leaves_it_and_the_claim_be() {
    let harness = Harness::new();
    let id = add(&harness);
    let claim = harness.take(id);
    let taken = harness.owners_session();
    git(
        &harness.root,
        &["branch", &harness.branch(1), "origin/main"],
    );
    git(&taken.checkout, &["switch", "-q", &harness.branch(1)]);
    let before = Checkout::dirtied(&taken.checkout);
    harness.session_answers(&taken, vec![Answer::Says(Submitted::Done)]);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.taken_by = Some(taken.clone());
    let settled = lane::run(&mut setup, hands_back_after_its_session, &claim);
    drop(setup);
    drop(store);
    let refused = format!("{settled:?}");
    assert!(
        refused.contains("which wf never switches it off") && refused.contains("switch --detach"),
        "{refused}"
    );
    before.unchanged();
    let unit = harness.unit(&claim);
    assert_ne!(unit.state, State::Claimed, "{unit:?}");
    assert_eq!(unit.holder, None, "{unit:?}");
}

fn ended(handover: &lane::Handover, how: &str) {
    handover.set(Handing::Ended {
        unit: tracker::UnitId(1),
        attempt: 1,
        how: how.to_owned(),
        heard: false,
    });
}

#[test]
fn a_units_ending_is_heard_once_whether_it_came_before_or_while_the_session_asked() {
    let wait = std::time::Duration::from_secs(60);
    let before = lane::Handover::new();
    ended(&before, "handed back");
    assert_eq!(before.unheard_ending(wait).as_deref(), Some("handed back"));
    assert_eq!(before.unheard_ending(wait), None);
    let during = std::sync::Arc::new(lane::Handover::new());
    during.set(Handing::Running {
        out_of_reach: None,
        unit: tracker::UnitId(1),
        attempt: 1,
    });
    let program = {
        let during = during.clone();
        std::thread::spawn(move || ended(&during, "handed back"))
    };
    assert_eq!(during.unheard_ending(wait).as_deref(), Some("handed back"));
    program.join().unwrap();
    assert_eq!(during.unheard_ending(wait), None);
    let heard_by_progress = lane::Handover::new();
    ended(&heard_by_progress, "landed");
    assert_eq!(
        heard_by_progress
            .hear_ending(tracker::UnitId(1), 1)
            .as_deref(),
        Some("landed")
    );
    assert_eq!(heard_by_progress.unheard_ending(wait), None);
    assert_eq!(
        lane::Handover::new().unheard_ending(std::time::Duration::ZERO),
        None
    );
}

#[test]
fn a_lane_picking_up_an_owners_unit_after_a_rebase_starts_at_the_rebased_commit() {
    let harness = Harness::new();
    let claim = harness.take(add(&harness));
    let mut store = harness.store();
    let rebased = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.taken_by = Some(harness.owners_session());
        let mut cx = lane::Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        support::push_elsewhere(&harness.origin, "shared.txt", "shared");
        cx.rebase_onto_tip(&workspace).unwrap()
    };
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = lane::Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    assert_eq!(cx.rebase_onto_tip(&workspace).unwrap(), rebased);
    assert_eq!(
        git(&workspace.path, &["rev-parse", "HEAD"]),
        support::remote_head(&harness),
        "rebuild the lane's tree from the latest rebase or session"
    );
}

fn gates_slowly(cx: &mut lane::Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, lane::Stop> {
    let gate = [support::check("slow", "slow")];
    match support::fix_and_gate_with(cx, unit, &gate)? {
        Ok(_) => Ok(Outcome::Cant {
            why: String::from(PASSED),
        }),
        Err(outcome) => Ok(outcome),
    }
}

#[test]
fn a_units_check_left_under_another_runner_outlasts_its_limit_unstopped_and_then_ends_on_its_merits()
 {
    quiet_crashes();
    let harness = Harness::new();
    let claim = harness.take(add(&harness));
    let taken = harness.owners_session();
    let answers = vec![
        Answer::Writes("hello, world"),
        Answer::Says(Submitted::Done),
    ];
    harness.session_answers(&taken, answers);
    let clock = std::sync::Arc::downgrade(&harness.clock);
    harness.check_does("slow", move |_| {
        let clock = clock.upgrade().unwrap();
        clock.on_sleep(|_| std::panic::panic_any(CRASH));
        vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }]
    });
    let runs_under = |os: &dyn os::Os| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.os = os;
        setup.taken_by = Some(taken.clone());
        lane::run(&mut setup, gates_slowly, &claim)
    };
    let crashes_under = |os: &dyn os::Os| {
        let run = std::panic::AssertUnwindSafe(|| runs_under(os));
        let ended = std::panic::catch_unwind(run);
        assert!(ended.is_err(), "under {}: {ended:?}", os.runner_name());
    };
    crashes_under(&*harness.os);

    let past_its_limit = harness.clock.now() + jiff::SignedDuration::from_mins(20);
    harness.clock.on_sleep(move |now| {
        if now > past_its_limit {
            std::panic::panic_any(CRASH);
        }
    });
    let supervisor = test_services::Scripted::called(os::JOB_SUPERVISOR);
    taken
        .handover
        .set(Handing::running(claim.unit.id, claim.attempt));
    crashes_under(&supervisor);
    let Handing::Running {
        out_of_reach: Some(left),
        ..
    } = taken.handover.now()
    else {
        panic!("{:?}", taken.handover.now());
    };
    assert_eq!(left.under.started_under, "systemd");
    assert!(left.is_still_out_of_reach_of(&supervisor));
    assert!(!left.is_still_out_of_reach_of(&*harness.os));
    let job = jobs::load_job(&harness.sql(), left.job).unwrap();
    assert_eq!(job.state, machines::job::State::Running);

    harness.clock.clear_on_sleep();
    let check = &starts_of(&harness, "slow")[0].name;
    harness.os.set(check, exited(0));
    let settled = runs_under(&*harness.os);
    assert!(
        matches!(&settled.ended, Ok(Outcome::Cant { why }) if why == PASSED),
        "{settled:?}"
    );
}
