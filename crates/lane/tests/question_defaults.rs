#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use jiff::SignedDuration;
use jobs::Request;
use lane::{
    Clock, Cx, Keeper, Kept, Member, Mode, Outcome, OwnerQuestion, Programs,
    SETTLED_WITHOUT_THE_OWNER, Said, Stop, Submitted,
};
use machines::unit::State;
use os::Observed;
use support::{Harness, SessionPlan, exited, prompt_of, starts_of};
use tracker::{NewUnit, QuestionOption, Resolution, Run, Runs, Tracker, UnitId, Up};

const HOUR: SignedDuration = SignedDuration::from_hours(1);

fn asker(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    match cx.session_until_settled(&workspace, &support::ask("Paint the shed."), 2)? {
        Said::Done { report, .. } => Ok(Outcome::Finished { note: report }),
        other => Ok(support::outcome_of(other).unwrap()),
    }
}

fn work(harness: &Harness) {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    lane::work(
        &mut setup,
        &Programs::new().with("asker", asker),
        Mode::UntilEmpty,
    )
    .unwrap();
}

fn painter_who_asks(harness: &Harness, default: &str, after: Option<SignedDuration>) -> UnitId {
    let painter = Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title: "paint the shed",
                kind: "asker",
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap();
    let options = ["green", "red"].map(|key| QuestionOption {
        key: key.to_owned(),
        label: key.to_uppercase(),
        changes: format!("the shed is {key}"),
    });
    harness.plan(SessionPlan {
        writes: vec![(String::from("primer.txt"), String::from("primed"))],
        asks: vec![OwnerQuestion {
            question: String::from("Which colour?"),
            options: options.to_vec(),
            default: Some(default.to_owned()),
            default_after: after,
            ..OwnerQuestion::default()
        }],
        submits: vec![(Submitted::Needs, String::from("Which colour?"))],
        then: vec![exited(0)],
        ..SessionPlan::default()
    });
    painter
}

fn waiting_painter(harness: &Harness) -> UnitId {
    let painter = painter_who_asks(harness, "green", Some(HOUR * 2));
    harness.plan(SessionPlan::writes("paint.txt", "green"));
    work(harness);
    assert_eq!(state(harness, painter), State::Waiting);
    painter
}

fn state(harness: &Harness, unit: UnitId) -> State {
    Tracker::new(&mut harness.store())
        .show(unit)
        .unwrap()
        .0
        .state
}

fn resolution(harness: &Harness) -> Option<Resolution> {
    Tracker::new(&mut harness.store()).questions().unwrap()[0]
        .resolution
        .clone()
}

fn up(harness: &Harness) -> Run {
    Runs::new(&mut harness.store())
        .up(
            &Up {
                lanes: Some(1),
                ..Up::default()
            },
            harness.clock.now(),
        )
        .unwrap()
        .run
}

fn kept_by(
    harness: &Harness,
    shortest: Option<SignedDuration>,
    looks: &mut dyn FnMut(&mut dyn FnMut() -> Kept),
) {
    for member in ["member lane-1", "member lander"] {
        harness.check_ends(
            member,
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }],
        );
    }
    let mut store = harness.store();
    let launch = |member: Member, _: &Run| Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("member"), member.to_string()],
        dir: harness.root.clone(),
        env: Default::default(),
        output_dir: harness.state_dir.join(lane::JOBS_DIR),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(1),
        time_limit: None,
        tag: None,
    };
    let mut keeper = Keeper::new(
        &mut store,
        &*harness.os,
        &*harness.clock,
        &launch,
        support::first_build(),
        &support::installed_first_build,
    )
    .questions_take_defaults_after(shortest);
    looks(&mut || keeper.keep(&mut || Ok(())).unwrap());
}

#[test]
fn a_unit_whose_question_nobody_answers_goes_on_with_the_default_and_says_the_factory_chose_it() {
    let harness = Harness::new();
    let painter = waiting_painter(&harness);
    let waits = || {
        Tracker::new(&mut harness.store())
            .wait_of(painter, harness.clock.now())
            .unwrap()
            .unwrap()
    };
    assert!(
        waits().only_the_owner_moves().is_some(),
        "with no open run nothing counts the time"
    );
    up(&harness);
    kept_by(&harness, Some(HOUR), &mut |look| {
        look();
        harness.clock.advance(HOUR);
        look();
        assert_eq!(resolution(&harness), None);
        let waiting = waits();
        assert_eq!(waiting.only_the_owner_moves(), None);
        assert_eq!(
            waiting.things[0].stands.to_string(),
            "open, takes its default green if nobody answers for another 1h of an open run"
        );
        harness.clock.advance(HOUR);
        look();
    });
    assert!(matches!(
        resolution(&harness),
        Some(Resolution::Defaulted { .. })
    ));

    work(&harness);
    assert_eq!(state(&harness, painter), State::Done);
    let by_silence = "the factory chose it because nobody answered within 2h";
    let (_, moves) = Tracker::new(&mut harness.store()).show(painter).unwrap();
    assert!(
        moves
            .iter()
            .any(|moved| moved.note.contains("defaulted to green")
                && moved.note.contains(by_silence)),
        "{moves:?}"
    );
    let prompt = prompt_of(&starts_of(&harness, "claude")[1]);
    assert!(prompt.contains(SETTLED_WITHOUT_THE_OWNER), "{prompt}");
    assert!(prompt.contains(by_silence), "{prompt}");
    assert!(!prompt.contains("the owner chose"), "{prompt}");
}

fn joined_by(
    default: &str,
    after: Option<SignedDuration>,
    looks: &mut dyn FnMut(&Harness, &mut dyn FnMut() -> Kept),
) {
    let harness = Harness::new();
    let first = painter_who_asks(&harness, "green", Some(HOUR * 2));
    let second = painter_who_asks(&harness, default, after);
    work(&harness);
    for painter in [first, second] {
        assert_eq!(state(&harness, painter), State::Waiting);
    }
    let asked = Tracker::new(&mut harness.store()).questions().unwrap();
    assert_eq!(asked.len(), 1, "the second session joined the first's");
    up(&harness);
    kept_by(&harness, Some(HOUR), &mut |look| {
        look();
        looks(&harness, look);
    });
}

#[test]
fn a_session_that_joins_a_question_without_allowing_its_default_leaves_it_to_the_owner() {
    for (default, after) in [("green", None), ("red", Some(HOUR * 2))] {
        joined_by(default, after, &mut |harness, look| {
            harness.clock.advance(HOUR * 99);
            look();
            assert_eq!(resolution(harness), None, "{default} {after:?}");
        });
    }
}

#[test]
fn the_longer_time_holds_for_two_sessions_that_ask_the_same() {
    for (after, holds) in [(HOUR * 8, HOUR * 8), (HOUR, HOUR * 2)] {
        joined_by("green", Some(after), &mut |harness, look| {
            harness.clock.advance(holds - SignedDuration::from_mins(1));
            look();
            assert_eq!(resolution(harness), None, "{after:?}");
            harness.clock.advance(SignedDuration::from_mins(1));
            look();
            assert!(
                matches!(resolution(harness), Some(Resolution::Defaulted { .. })),
                "{after:?}"
            );
        });
    }
}

#[test]
fn a_factory_that_does_not_allow_it_leaves_the_question_to_the_owner() {
    let harness = Harness::new();
    waiting_painter(&harness);
    up(&harness);
    kept_by(&harness, None, &mut |look| {
        look();
        harness.clock.advance(HOUR * 99);
        look();
    });
    assert_eq!(resolution(&harness), None);
}

#[test]
fn time_with_no_keeper_or_no_open_run_or_a_sleeping_machine_does_not_count() {
    let harness = Harness::new();
    waiting_painter(&harness);
    let run = up(&harness);
    kept_by(&harness, Some(HOUR), &mut |look| {
        look();
        harness.clock.suspend(HOUR * 9);
        look();
        harness.clock.advance(HOUR);
        look();
    });
    harness.clock.advance(HOUR * 9);
    let now = harness.clock.now();
    kept_by(&harness, Some(HOUR), &mut |look| {
        look();
        assert!(Runs::new(&mut harness.store()).close(&run, || now).unwrap());
        assert_eq!(look(), Kept::NoRun);
        harness.clock.advance(HOUR * 9);
        assert_eq!(look(), Kept::NoRun);
        up(&harness);
        look();
        harness.clock.advance(HOUR - SignedDuration::from_secs(1));
        look();
        assert_eq!(resolution(&harness), None);
        harness.clock.advance(SignedDuration::from_secs(1));
        look();
    });
    assert!(matches!(
        resolution(&harness),
        Some(Resolution::Defaulted { .. })
    ));
}
