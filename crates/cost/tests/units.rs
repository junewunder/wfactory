#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::num::NonZeroU32;

use cost::Usage;
use support::{
    Factory, Partial, Ran, Reported, Review, ReviewWithoutReviewer, Session, SessionInFlight,
    Unreported, WithoutCached, at, log_ended, used,
};
use tracker::{Runs, UnitId};

fn lands_on_its_third_attempt(factory: &mut Factory) -> UnitId {
    let unit = factory.adds("Greet the world");
    let first = factory.attempts(
        unit,
        1,
        &[
            Ran("workspace"),
            Session(Reported(1, 10, 100)),
            Ran("check"),
        ],
    );
    factory
        .tracker()
        .release(unit, first, "the gate failed", at(2))
        .unwrap();
    let second = factory.attempts(
        unit,
        3,
        &[
            Session(Reported(2, 20, 200)),
            Ran("check"),
            Review(Reported(4, 40, 400)),
            Session(Reported(8, 80, 800)),
        ],
    );
    factory
        .tracker()
        .release(unit, second, "the fix failed", at(4))
        .unwrap();
    let third = factory.attempts(
        unit,
        5,
        &[
            Session(Reported(16, 160, 1600)),
            Ran("pull_request"),
            Session(Reported(32, 320, 3200)),
            Review(Reported(64, 640, 6400)),
        ],
    );
    assert_eq!(third, 3);
    factory.lands(unit, third, 100);
    unit
}

#[test]
fn a_unit_landed_on_its_third_attempt_shows_every_attempts_sessions_under_their_steps() {
    let mut factory = Factory::new();
    let unit = lands_on_its_third_attempt(&mut factory);
    let shown = factory.units(None);
    let [landed] = &shown.landed.units[..] else {
        panic!("{shown:?}");
    };
    assert_eq!((landed.unit, landed.state.as_str()), (unit, "done"));
    let figures = landed.figures;
    assert_eq!(
        (figures.attempts_counted, figures.attempts_not_counted),
        (3, 0)
    );
    assert_eq!(figures.implementation, used(3, 19, 190, 1900));
    assert_eq!(figures.repair, used(2, 40, 400, 4000));
    assert_eq!(figures.review, used(2, 68, 680, 6800));
    assert_eq!(
        figures.total,
        used(7, 127, 1270, 12700),
        "Read every attempt of the unit, not only its last"
    );
    assert_eq!(shown.landed.totals, figures);
    assert!(shown.in_flight.units.is_empty() && shown.ended_without_landing.units.is_empty());
}

#[test]
fn a_session_that_reported_no_usage_is_unknown_and_its_totals_say_so() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    factory.attempts(
        unit,
        1,
        &[
            Session(Reported(1000, 2000, 3000)),
            Session(Unreported),
            Session(WithoutCached(7, 7)),
            SessionInFlight,
        ],
    );
    let shown = factory.units(None);
    let expected = Usage {
        sessions: 4,
        usage_unknown: 3,
        input_tokens: Some(1007),
        cached_input_tokens: Some(2000),
        output_tokens: Some(3007),
    };
    assert_eq!(shown.in_flight.units[0].figures.total, expected);
    assert_eq!(shown.in_flight.totals.total, expected);
    let human = shown.human();
    let total = human
        .lines()
        .find(|line| line.ends_with("total, in flight"))
        .unwrap();
    assert!(
        total.contains("at least 1,007") && total.contains("at least 2,000"),
        "{human}"
    );
}

#[test]
fn the_log_alone_tells_what_its_sessions_and_reviews_used_once_the_journal_is_gone() {
    let mut factory = Factory::new();
    lands_on_its_third_attempt(&mut factory);
    let dir = factory.dir.path().to_owned();
    let total = factory.units(None).landed.totals.total;
    std::fs::remove_file(dir.join("state.db")).unwrap();
    let reader = logdb::Reader::open(&dir.join("log.db"), None).unwrap();
    assert_eq!(cost::logged_usage(&reader).unwrap(), total);
    drop(factory);
}

#[test]
fn a_stopped_sessions_partial_totals_are_lower_bounds_even_with_all_three_token_fields() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    factory.attempts(unit, 1, &[Session(Partial(10, 20, 30))]);
    let figures = cost::unit_usage(factory.dir.path(), unit).unwrap();
    assert_eq!(figures, factory.units(None).in_flight.units[0].figures);
    assert_eq!(
        figures.total,
        Usage {
            usage_unknown: 1,
            ..used(1, 10, 20, 30)
        },
        "Keep the tokens a stopped session reported and count its incomplete usage as unknown"
    );
    assert_eq!(
        figures.total.in_words(figures.total.input_tokens),
        "at least 10"
    );
}

#[test]
fn a_unit_whose_sessions_reported_nothing_shows_unknown_and_never_zero_tokens() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    factory.attempts(unit, 1, &[Session(Unreported)]);
    let shown = factory.units(None);
    let total = shown.in_flight.totals.total;
    assert_eq!(
        (total.sessions, total.usage_unknown, total.input_tokens),
        (1, 1, None)
    );
    let human = shown.human();
    let row = human
        .lines()
        .find(|line| line.ends_with(&format!("Greet the world ({unit})")))
        .unwrap();
    assert_eq!(row.matches("unknown").count(), 3, "{human}");
}

#[test]
fn a_stuck_unit_is_under_ended_without_landing_and_in_no_landed_total() {
    let mut factory = Factory::new();
    lands_on_its_third_attempt(&mut factory);
    let landed_alone = factory.units(None).landed;
    let stuck = factory.adds("Never lands");
    let attempt = factory.attempts(stuck, 200, &[Session(Reported(5, 6, 7))]);
    factory
        .tracker()
        .escalate(stuck, attempt, "cannot", at(201))
        .unwrap();
    let shown = factory.units(None);
    assert_eq!(shown.landed, landed_alone);
    let [ended] = &shown.ended_without_landing.units[..] else {
        panic!("{shown:?}");
    };
    assert_eq!((ended.unit, ended.state.as_str()), (stuck, "stuck"));
    assert_eq!(shown.ended_without_landing.totals.total, used(1, 5, 6, 7));
}

#[test]
fn a_unit_done_without_landing_is_not_landed() {
    let mut factory = Factory::new();
    let unit = factory.adds("Only reports");
    let attempt = factory.attempts(unit, 1, &[Session(Reported(5, 6, 7))]);
    factory
        .tracker()
        .finish(unit, attempt, "reported", at(2))
        .unwrap();
    let shown = factory.units(None);
    assert!(shown.landed.units.is_empty());
    assert_eq!(shown.ended_without_landing.units[0].unit, unit);
}

#[test]
fn since_picks_units_and_keeps_all_a_picked_unit_used() {
    let mut factory = Factory::new();
    lands_on_its_third_attempt(&mut factory);
    let stuck = factory.adds("Never lands");
    let attempt = factory.attempts(stuck, 200, &[Session(Reported(5, 6, 7))]);
    factory
        .tracker()
        .escalate(stuck, attempt, "cannot", at(201))
        .unwrap();
    factory
        .tracker()
        .note(stuck, "looked at it", at(500))
        .unwrap();
    let open = factory.adds("Still going");
    factory.attempts(open, 202, &[]);
    let whole = factory.units(None);
    let at_the_landing = factory.units(Some(at(100)));
    assert_eq!(at_the_landing.landed, whole.landed);
    let later = factory.units(Some(at(150)));
    assert!(later.landed.units.is_empty());
    assert_eq!(later.ended_without_landing, whole.ended_without_landing);
    let after_the_note = factory.units(Some(at(300)));
    assert!(
        after_the_note.ended_without_landing.units.is_empty(),
        "A note on a stuck unit is not when it got stuck"
    );
    assert_eq!(after_the_note.in_flight.units[0].unit, open);
}

#[test]
fn an_attempt_that_did_not_count_is_shown_apart_and_its_usage_kept() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    let first = factory.attempts(unit, 1, &[Session(Reported(1, 1, 1))]);
    Runs::new(&mut factory.store)
        .do_not_count(unit, first, "the provider was out", at(2))
        .unwrap();
    factory
        .tracker()
        .release(unit, first, "the provider was out", at(3))
        .unwrap();
    factory.attempts(unit, 4, &[Session(Reported(2, 2, 2))]);
    let figures = factory.units(None).in_flight.units[0].figures;
    assert_eq!(
        (figures.attempts_counted, figures.attempts_not_counted),
        (1, 1)
    );
    assert_eq!(figures.total, used(2, 3, 3, 3));
}

#[test]
fn one_units_usage_includes_its_handed_back_attempt_and_matches_its_row_alone() {
    let mut factory = Factory::new();
    lands_on_its_third_attempt(&mut factory);
    let unit = factory.adds("Greet again");
    let first = factory.attempts(unit, 101, &[Session(Reported(1000, 2000, 3000))]);
    Runs::new(&mut factory.store)
        .do_not_count(unit, first, "the provider was out", at(102))
        .unwrap();
    factory
        .tracker()
        .release(unit, first, "try later", at(103))
        .unwrap();
    factory.attempts(
        unit,
        104,
        &[
            Session(Reported(100, 200, 300)),
            Ran("check"),
            Session(Reported(10, 20, 30)),
            Review(Reported(1, 2, 3)),
        ],
    );
    let figures = cost::unit_usage(factory.dir.path(), unit).unwrap();
    assert_eq!(figures, factory.units(None).in_flight.units[0].figures);
    assert_eq!(
        (figures.attempts_counted, figures.attempts_not_counted),
        (1, 1)
    );
    assert_eq!(figures.implementation, used(2, 1100, 2200, 3300));
    assert_eq!(figures.repair, used(1, 10, 20, 30));
    assert_eq!(figures.review, used(1, 1, 2, 3));
    assert_eq!(
        figures.total,
        used(4, 1111, 2222, 3333),
        "Include every attempt of this unit and no other unit"
    );
}

#[test]
fn a_review_no_reviewer_ran_for_is_no_session() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    factory.attempts(unit, 1, &[ReviewWithoutReviewer]);
    let figures = factory.units(None).in_flight.units[0].figures;
    assert_eq!(figures.total, Usage::default());
}

#[test]
fn a_session_logged_twice_after_a_crash_counts_once() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    let attempt = factory.attempts(unit, 1, &[Session(Reported(1, 2, 3))]);
    let effect = factory
        .store
        .sql()
        .unwrap()
        .query_row("SELECT id FROM effect", [], |row| row.get(0))
        .unwrap();
    factory.logging(|| log_ended(unit, attempt, effect, Session(Reported(1, 2, 3))));
    let figures = factory.units(None).in_flight.units[0].figures;
    assert_eq!(figures.total, used(1, 1, 2, 3));
}

#[test]
fn a_requeue_with_a_number_of_attempts_keeps_the_usage_of_the_attempts_before_it() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    let first = factory.attempts(unit, 1, &[Session(Reported(1, 1, 1))]);
    factory
        .tracker()
        .escalate(unit, first, "it failed", at(2))
        .unwrap();
    factory
        .tracker()
        .requeue_with_attempts(unit, NonZeroU32::new(3).unwrap(), "", at(3))
        .unwrap();
    factory.attempts(unit, 4, &[Session(Reported(2, 2, 2))]);
    let figures = factory.units(None).in_flight.units[0].figures;
    assert_eq!(
        (figures.attempts_counted, figures.attempts_not_counted),
        (2, 0)
    );
    assert_eq!(figures.total, used(2, 3, 3, 3));
}
