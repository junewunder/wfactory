#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};

use lane::{Clock, Cx, Fate, Outcome, Preview, Program, Programs, Stop};
use machines::unit::State;
use os::{Build, Observed};
use support::{
    CRASH, Harness, SessionPlan, ask, effects, first_build, fix_and_check, next_build,
    quiet_crashes, starts_of,
};
use tracker::{Claim, Unit};

const NOTES: &str = "notes.md";

fn fix_with_another_prompt(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let asked = ask(&format!("{}\n\nSay it warmly.", unit.body));
    cx.session(&workspace, &asked)?;
    Ok(Outcome::Finished {
        note: String::from("said"),
    })
}

fn fix_with_another_first_step(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.gather(&workspace, NOTES, |_| {
        Ok::<_, String>(String::from("Say it warmly."))
    })?;
    cx.session(&workspace, &ask(&unit.body))?;
    Ok(Outcome::Finished {
        note: String::from("said"),
    })
}

fn opens_the_cache_then_asks_a_longer_session(
    cx: &mut Cx<'_>,
    unit: &Unit,
) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let _cache = cx.cache()?;
    cx.session(
        &workspace,
        &lane::Ask {
            time_limit: jiff::SignedDuration::from_mins(90),
            ..ask(&unit.body)
        },
    )?;
    Ok(Outcome::Finished {
        note: String::from("said"),
    })
}

fn swallows_the_preview(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let _swallowed = cx.session(&workspace, &ask(&unit.body));
    cx.gather(&workspace, NOTES, |_| Ok::<_, String>(String::from("more")))?;
    Ok(Outcome::Finished {
        note: String::from("went on"),
    })
}

fn crash_while_the_session_runs(harness: &Harness, claim: &Claim) {
    harness.plan(SessionPlan {
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done("hello, world")
    });
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(CRASH);
        }
    });
    quiet_crashes();
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        lane::run(&mut setup, fix_and_check, claim)
    }));
    assert!(crashed.is_err(), "the run was meant to crash");
    harness.clock.clear_on_sleep();
}

struct Seen {
    effects: Vec<(i64, i64, String, bool)>,
    calls: usize,
    transitions: i64,
}

fn seen(harness: &Harness) -> Seen {
    Seen {
        effects: effects(harness),
        calls: harness.os.calls().len(),
        transitions: harness
            .sql()
            .query_row("SELECT count(*) FROM transition", [], |row| row.get(0))
            .unwrap(),
    }
}

fn preview_on(harness: &Harness, build: Build, program: Program) -> Vec<Preview> {
    let before = seen(harness);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.build = build.into();
    let previews = lane::preview(
        &mut setup,
        &Programs::new().with("unit", program),
        lane::serial,
    )
    .unwrap();
    drop(setup);
    let after = seen(harness);
    assert_eq!(after.effects, before.effects, "a preview writes no step");
    assert_eq!(after.calls, before.calls, "a preview asks the OS nothing");
    assert_eq!(
        after.transitions, before.transitions,
        "a preview changes no state"
    );
    previews
}

fn the_one(previews: Vec<Preview>) -> Preview {
    let [preview] = <[Preview; 1]>::try_from(previews).unwrap();
    preview
}

fn session_started_at(harness: &Harness) -> jiff::Timestamp {
    let millis: i64 = harness
        .sql()
        .query_row(
            "SELECT started_at FROM effect WHERE kind = 'session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    jiff::Timestamp::from_millisecond(millis).unwrap()
}

#[test]
fn a_preview_on_the_build_that_began_a_session_says_the_unit_carries_on_at_it_and_changes_nothing()
{
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    crash_while_the_session_runs(&harness, &claim);
    let preview = the_one(preview_on(&harness, first_build(), fix_and_check));
    assert_eq!(preview.unit, claim.unit.id);
    assert_eq!(preview.attempt, claim.attempt);
    assert_eq!(preview.state, State::Claimed);
    assert_eq!(
        preview.fate,
        Fate::CarriesOn {
            step: Some(1),
            step_kind: Some(String::from("session")),
            begun: true,
        }
    );
    assert_eq!(preview.session_since, Some(session_started_at(&harness)));
}

#[test]
fn a_preview_on_a_build_that_changed_only_the_prompt_says_the_session_is_kept() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    crash_while_the_session_runs(&harness, &claim);
    let preview = the_one(preview_on(&harness, next_build(), fix_with_another_prompt));
    assert_eq!(preview.fate, Fate::KeepsItsSession { step: 1 });
    assert!(!preview.fate.hands_back());
}

#[test]
fn a_preview_on_a_build_that_asks_another_step_says_the_unit_is_handed_back_as_the_lane_then_does()
{
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    crash_while_the_session_runs(&harness, &claim);
    let preview = the_one(preview_on(
        &harness,
        next_build(),
        fix_with_another_first_step,
    ));
    let Fate::HandedBack { step: 1, why } = &preview.fate else {
        panic!("{preview:?}");
    };
    assert!(
        why.contains(&format!("begun by wf build {}", first_build())),
        "{why}"
    );
    assert!(why.contains(NOTES), "{why}");
    assert!(preview.fate.hands_back());
    assert_eq!(preview.session_since, Some(session_started_at(&harness)));
    assert_eq!(harness.unit(&claim).state, State::Claimed);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.build = next_build().into();
    let settled = lane::run(&mut setup, fix_with_another_first_step, &claim);
    let Err(stop @ Stop::FromAnotherBuild { seq: 1, .. }) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!(&stop.to_string(), why);
}

#[test]
fn a_preview_on_the_build_that_began_the_steps_says_a_unit_asked_another_step_diverges() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    crash_while_the_session_runs(&harness, &claim);
    let preview = the_one(preview_on(
        &harness,
        first_build(),
        fix_with_another_first_step,
    ));
    let Fate::Diverges { step: 1, why } = &preview.fate else {
        panic!("{preview:?}");
    };
    assert!(why.contains(NOTES), "{why}");
    assert!(preview.fate.holds_up_a_move() && !preview.fate.hands_back());
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let settled = lane::run(&mut setup, fix_with_another_first_step, &claim);
    let Err(stop @ Stop::Diverged { seq: 1, .. }) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!(&stop.to_string(), why);
}

#[test]
fn a_program_that_swallows_where_the_preview_stops_still_does_no_step_after_it() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    crash_while_the_session_runs(&harness, &claim);
    let preview = the_one(preview_on(&harness, first_build(), swallows_the_preview));
    assert_eq!(
        preview.fate,
        Fate::CarriesOn {
            step: Some(1),
            step_kind: Some(String::from("session")),
            begun: true,
        }
    );
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn a_unit_claimed_but_not_yet_begun_carries_on_at_its_first_step_and_no_tree_is_made() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let preview = the_one(preview_on(&harness, next_build(), fix_and_check));
    assert_eq!(
        preview.fate,
        Fate::CarriesOn {
            step: Some(0),
            step_kind: Some(String::from("workspace")),
            begun: false,
        }
    );
    assert_eq!(preview.session_since, None);
    assert!(!lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt).exists());
}

#[test]
fn a_preview_leaves_out_units_owners_sessions_hold_and_queued_ones() {
    let harness = Harness::new();
    let lanes = harness.claim("held by a lane");
    let mut store = harness.store();
    let mut tracker = tracker::Tracker::new(&mut store);
    let taken = tracker
        .add("taken", "by a session", "unit", harness.clock.now())
        .unwrap();
    tracker
        .add("queued", "wait", "unit", harness.clock.now())
        .unwrap();
    drop(store);
    harness.take(taken);
    let previews = preview_on(&harness, next_build(), fix_and_check);
    let units: Vec<_> = previews.iter().map(|preview| preview.unit).collect();
    assert_eq!(units, [lanes.unit.id]);
}

#[test]
fn a_preview_stopped_before_a_step_the_journal_holds_cannot_tell_and_holds_up_a_move() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    crash_while_the_session_runs(&harness, &claim);
    let preview = the_one(preview_on(
        &harness,
        next_build(),
        opens_the_cache_then_asks_a_longer_session,
    ));
    assert_eq!(
        preview.fate,
        Fate::CannotTell {
            step: 1,
            step_kind: String::from("cache"),
        }
    );
    assert!(preview.fate.holds_up_a_move());
    assert!(!preview.fate.hands_back());
}

#[test]
fn a_preview_writes_the_kind_of_unit_and_the_kind_of_step_under_their_own_names() {
    let harness = Harness::new();
    harness.claim("fix the greeting");
    let preview = the_one(preview_on(&harness, next_build(), fix_and_check));
    let written = serde_json::to_value(&preview).unwrap();
    assert_eq!(
        (&written["kind"], &written["step_kind"]),
        (&"unit".into(), &"workspace".into()),
        "{written}"
    );
}

#[test]
fn a_changed_default_provider_hands_back_before_touching_the_running_job() {
    let harness = Harness::new();
    let claim = harness.claim("change providers");
    crash_while_the_session_runs(&harness, &claim);
    let before = seen(&harness);
    let mut store = harness.store();
    let other = lane::Codex::new("test");
    let mut setup = harness.setup(&mut store, &other);
    setup.settings.build = next_build().into();
    let preview = the_one(
        lane::preview(
            &mut setup,
            &Programs::new().with("unit", fix_and_check),
            lane::serial,
        )
        .unwrap(),
    );
    assert!(
        matches!(preview.fate,Fate::HandedBack{step:1,ref why} if why.contains("codex")),
        "{preview:?}"
    );
    let after = seen(&harness);
    assert_eq!(before.effects, after.effects);
    assert_eq!(before.calls, after.calls);
    assert_eq!(before.transitions, after.transitions);
}

#[test]
fn a_preview_on_a_build_with_a_newer_store_says_whose_running_session_has_its_tools_exchanged() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    crash_while_the_session_runs(&harness, &claim);
    let same_store = the_one(preview_on(&harness, next_build(), fix_and_check));
    assert!(!same_store.exchanges_tools);
    store::rewrite_as_of(&harness.db, "run_stack_lander").unwrap();
    for (n, (program, exchanges)) in [
        (fix_and_check as Program, true),
        (fix_with_another_prompt, true),
        (fix_with_another_first_step, false),
    ]
    .into_iter()
    .enumerate()
    {
        let copy = harness.dir.path().join(format!("copy-{n}.db"));
        let mut store = store::Store::read_a_copy(&harness.db, &copy).unwrap();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.build = next_build().into();
        let programs = Programs::new().with("unit", program);
        let preview = the_one(lane::preview(&mut setup, &programs, lane::serial).unwrap());
        assert_eq!(preview.exchanges_tools, exchanges, "{:?}", preview.fate);
    }
}
