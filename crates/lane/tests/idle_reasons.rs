#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Clock, Cx, LaneKind, Mode, Outcome, Programs, Setup, Stop, TakeFailed, Wait};
use support::{Capture, Harness, captured_by, first_build, next_build};
use tracker::{
    ClaimHours, NewQuestion, NewUnit, On, Onto, QuestionRef, RunId, Runs, StopTime, Tracker, Up,
};

const IDLE: SignedDuration = SignedDuration::from_secs(20);
const MINUTE: SignedDuration = SignedDuration::from_mins(1);
const HOUR: SignedDuration = SignedDuration::from_hours(1);
const BAD_GATEWAY: &str = "HTTP 502: Bad Gateway (https://api.github.com/graphql)";
const NOT_REASONS: [&str; 1] = ["lane.resumed"];

fn waits_for_its_answer(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    cx.workspace()?;
    cx.wait_on(Wait::on(vec![On::Question(question(&unit.title))]))?;
    Ok(Outcome::finished("painted"))
}

fn question(name: &str) -> QuestionRef {
    QuestionRef::Name(name.to_owned())
}

struct Said {
    looks: usize,
    events: Vec<(String, i64)>,
}

fn looks_as_a_kept_lane_does(
    harness: &Harness,
    stretch: SignedDuration,
    of: impl FnOnce(&mut Setup<'_>),
    mut before_each_look: impl FnMut(SignedDuration, &mut Setup<'_>),
) -> Said {
    let programs = Programs::new().with("unit", waits_for_its_answer);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = tracker::lane_holder(1);
    of(&mut setup);
    let started = harness.clock.now();
    let mut said = Said {
        looks: 0,
        events: Vec::new(),
    };
    loop {
        let since = harness.clock.now().duration_since(started);
        if since > stretch {
            return said;
        }
        before_each_look(since, &mut setup);
        let capture = Capture::default();
        captured_by(&capture, || {
            lane::work(&mut setup, &programs, Mode::Once).unwrap();
        });
        said.looks += 1;
        let logged = capture.0.lock().unwrap();
        said.events.extend(
            logged
                .iter()
                .map(|(name, _)| name)
                .filter(|name| name.starts_with("lane.") && !NOT_REASONS.contains(&name.as_str()))
                .map(|name| (name.clone(), since.as_mins())),
        );
        let now = harness.clock.now();
        let open_run = Runs::new(setup.store).open_run().unwrap();
        let zone = harness.clock.zone();
        let holds = lane::claim_holds(&harness.state_dir, open_run.as_ref(), now, &zone);
        harness.clock.advance(if holds.any() {
            holds.look_again_after(IDLE, now)
        } else {
            IDLE
        });
    }
}

fn at(events: &[(&str, i64)]) -> Vec<(String, i64)> {
    events
        .iter()
        .map(|(name, minute)| ((*name).to_owned(), *minute))
        .collect()
}

fn every_ten_minutes(name: &str) -> Vec<(String, i64)> {
    (0..=6).map(|tens| (name.to_owned(), tens * 10)).collect()
}

fn up(harness: &Harness, up: &Up) -> RunId {
    let now = harness.clock.now();
    let mut store = harness.store();
    let mut runs = Runs::new(&mut store);
    let run = runs.up(up, now).unwrap().run;
    runs.move_to_build(&run, &first_build(), || now).unwrap();
    run.id
}

fn one_lane() -> Up {
    Up {
        lanes: Some(1),
        ..Up::default()
    }
}

fn queued(harness: &Harness, title: &str, labels: &[String]) {
    let unit = NewUnit {
        title,
        kind: "unit",
        labels,
        ..NewUnit::default()
    };
    Tracker::new(&mut harness.store())
        .add_unit(&unit, harness.clock.now())
        .unwrap();
}

fn waiting_on(harness: &Harness, name: &str, labels: &[String]) {
    let asked = NewQuestion {
        title: "Which one?",
        name: Some(name),
        ..NewQuestion::default()
    };
    Tracker::new(&mut harness.store())
        .add_question(&asked, harness.clock.now())
        .unwrap();
    queued(harness, name, labels);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = tracker::lane_holder(1);
    let programs = Programs::new().with("unit", waits_for_its_answer);
    let settled = lane::work(&mut setup, &programs, Mode::Once).unwrap();
    assert!(matches!(settled[0].ended, Err(Stop::Suspended { .. })));
}

fn answer(harness: &Harness, name: &str) {
    Tracker::new(&mut harness.store())
        .answer(&question(name), None, "green", harness.clock.now())
        .unwrap();
}

fn hold_by_hand(harness: &Harness, run: RunId, why: &str) {
    let acting = tracker::Acting::new("overseer-1", why).unwrap();
    lane::hold_by_hand(&harness.state_dir, run, &acting, None, harness.clock.now()).unwrap();
}

#[test]
fn a_hold_by_the_operator_names_them_in_the_idle_reason() {
    let harness = Harness::new();
    let run = up(&harness, &one_lane());
    let held = lane::hold_by_hand(
        &harness.state_dir,
        run,
        &tracker::Acting::default(),
        None,
        harness.clock.now(),
    )
    .unwrap();
    assert_eq!(held.by, tracker::OWNER_ACTOR);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let (_, logs) =
        support::captured(|| lane::work(&mut setup, &Programs::new(), Mode::Once).unwrap());
    assert_eq!(
        logs.named("lane.claims_held")[0]["why"],
        "the operator: no reason given"
    );
}

#[test]
fn an_hour_under_a_hold_set_by_hand_logs_its_start_and_every_ten_minutes_after() {
    let harness = Harness::new();
    let run = up(&harness, &one_lane());
    queued(&harness, "paint the shed", &[]);
    hold_by_hand(&harness, run, "a game");
    let said = looks_as_a_kept_lane_does(&harness, HOUR, |_| {}, |_, _| {});
    assert!(said.looks >= 720, "{} looks", said.looks);
    assert_eq!(said.events, every_ten_minutes("lane.claims_held"));
}

#[test]
fn a_hold_with_another_reason_is_told_at_once() {
    let harness = Harness::new();
    let run = up(&harness, &one_lane());
    hold_by_hand(&harness, run, "a game");
    let changes = |since, _: &mut Setup<'_>| {
        if since == MINUTE * 3 {
            hold_by_hand(&harness, run, "a film");
        }
    };
    let said = looks_as_a_kept_lane_does(&harness, MINUTE * 14, |_| {}, changes);
    let held = "lane.claims_held";
    assert_eq!(said.events, at(&[(held, 0), (held, 3), (held, 13)]));
}

#[test]
fn an_hour_outside_the_runs_hours_logs_its_start_and_every_ten_minutes_after() {
    let harness = Harness::at("2026-12-01T12:00:00Z".parse().unwrap());
    let at_night = Up {
        hours: ClaimHours::Within("22:00-08:00".parse().unwrap()),
        ..one_lane()
    };
    up(&harness, &at_night);
    let said = looks_as_a_kept_lane_does(&harness, HOUR, |_| {}, |_, _| {});
    assert_eq!(said.events, every_ten_minutes("lane.claims_held"));
}

#[test]
fn an_hour_of_a_run_that_moves_logs_its_start_and_every_ten_minutes_after() {
    let harness = Harness::new();
    let run = up(&harness, &one_lane());
    let onto = Onto {
        build: next_build(),
        replayed: None,
    };
    Runs::new(&mut harness.store())
        .onto(onto)
        .up(&Up::default(), harness.clock.now())
        .unwrap();
    let of = |setup: &mut Setup<'_>| setup.settings.run = Some(run);
    let said = looks_as_a_kept_lane_does(&harness, HOUR, of, |_, _| {});
    assert_eq!(said.events, every_ten_minutes("lane.run_moves"));
}

#[test]
fn an_hour_that_only_finishes_waits_logs_its_start_and_every_ten_minutes_after() {
    let harness = Harness::new();
    waiting_on(&harness, "colour", &[]);
    let ends_soon = Up {
        until: StopTime::At(harness.clock.now() + MINUTE),
        grace: Some(HOUR * 3),
        ..one_lane()
    };
    let run = up(&harness, &ends_soon);
    harness.clock.advance(MINUTE);
    let of = |setup: &mut Setup<'_>| setup.settings.run = Some(run);
    let said = looks_as_a_kept_lane_does(&harness, HOUR, of, |_, _| {});
    assert_eq!(said.events, every_ten_minutes("lane.finishes_waits"));
}

fn fails_with(failure: impl Fn() -> TakeFailed + Send + Sync + 'static) -> LaneKind {
    LaneKind::new("issues", move |_| Err(failure()))
}

#[test]
fn an_hour_of_looks_that_fail_the_same_way_logs_the_start_and_every_ten_minutes_after() {
    let signed_out = || TakeFailed::GithubCall(String::from("run gh auth login"));
    let limited_until = support::start() + HOUR * 2;
    let limited = move || TakeFailed::RateLimited {
        until: limited_until,
        why: String::from("API rate limit exceeded"),
    };
    for (kind, event) in [
        (fails_with(signed_out), "lane.take_failed"),
        (fails_with(limited), "lane.take_waits_out_github"),
    ] {
        let harness = Harness::new();
        let of = |setup: &mut Setup<'_>| setup.kind = Some(kind);
        let said = looks_as_a_kept_lane_does(&harness, HOUR, of, |_, _| {});
        assert_eq!(said.events, every_ten_minutes(event));
    }
}

#[test]
fn looks_that_fail_under_a_hold_do_not_log_the_hold_and_the_failure_in_turn() {
    let harness = Harness::new();
    waiting_on(&harness, "colour", &[]);
    let run = up(&harness, &one_lane());
    let now = harness.clock.now();
    queued(&harness, "paint the shed", &[]);
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    let claim = tracker.claim("lane-2", HOUR, now).unwrap().unwrap();
    tracker
        .release(claim.unit.id, claim.attempt, "its lane stopped", now)
        .unwrap();
    hold_by_hand(&harness, run, "a game");
    let failure = || TakeFailed::Tracker(String::from("no such label"));
    let of = |setup: &mut Setup<'_>| setup.kind = Some(fails_with(failure));
    let said = looks_as_a_kept_lane_does(&harness, HOUR, of, |_, _| {});
    assert_eq!(said.events, every_ten_minutes("lane.take_failed"));
}

#[test]
fn an_hour_without_an_answer_from_github_is_one_outage_however_often_the_lane_tries_again() {
    let harness = Harness::new();
    let unanswered = || TakeFailed::Unanswered {
        said: String::from(BAD_GATEWAY),
        why: format!("gh issue list: {BAD_GATEWAY}"),
    };
    let of = |setup: &mut Setup<'_>| {
        setup.settings.gh.backoff.first_wait = lane::FIRST_WAIT;
        setup.settings.gh.backoff.longest_wait = lane::LONGEST_WAIT;
        setup.kind = Some(fails_with(unanswered));
    };
    let said = looks_as_a_kept_lane_does(&harness, HOUR, of, |_, _| {});
    let (first, rest) = said.events.split_first().unwrap();
    assert_eq!(*first, (String::from("lane.take_failed"), 0));
    assert!((5..=7).contains(&rest.len()), "{rest:?}");
    assert!(
        rest.iter()
            .all(|(name, _)| name == "lane.waits_out_an_outage"),
        "{rest:?}"
    );
}

#[test]
fn units_ready_under_other_labels_are_told_at_first_at_a_change_and_every_ten_minutes_after() {
    let harness = Harness::new();
    let paint = [String::from("paint")];
    waiting_on(&harness, "colour", &paint);
    waiting_on(&harness, "size", &paint);
    answer(&harness, "colour");
    let of = |setup: &mut Setup<'_>| setup.settings.labels.not = paint.to_vec();
    let changes = |since, _: &mut Setup<'_>| {
        if since == MINUTE * 3 {
            answer(&harness, "size");
        }
    };
    let said = looks_as_a_kept_lane_does(&harness, HOUR, of, changes);
    let ready: Vec<i64> = said
        .events
        .iter()
        .filter(|(name, _)| name == "lane.ready_under_other_labels")
        .map(|(_, minute)| *minute)
        .collect();
    assert_eq!(ready, [0, 3, 13, 23, 33, 43, 53]);
    assert!(said.events.len() <= ready.len() * 2, "{:?}", said.events);
}
