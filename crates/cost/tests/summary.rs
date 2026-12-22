#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use cost::{PerLandedChange, Spent};
use serde_json::{Value, json};
use support::{
    Factory, Partial, Ran, Reported, Review, Session, SessionInFlight, Step, Unreported, at,
};
use tracker::UnitId;

fn lands(factory: &mut Factory, title: &str, second: i64, steps: &[Step]) -> UnitId {
    let unit = factory.adds(title);
    let attempt = factory.attempts(unit, second, steps);
    factory.lands(unit, attempt, second);
    unit
}

fn gets_stuck(factory: &mut Factory, title: &str, second: i64, steps: &[Step]) {
    let unit = factory.adds(title);
    let attempt = factory.attempts(unit, second, steps);
    factory
        .tracker()
        .escalate(unit, attempt, "cannot", at(second))
        .unwrap();
}

fn spent(sessions: u64, input: u64, cached: u64, output: u64) -> Spent {
    Spent {
        sessions,
        usage_unknown: 0,
        tokens: Some(input + cached + output),
        input_tokens: Some(input),
        cached_input_tokens: Some(cached),
        output_tokens: Some(output),
    }
}

#[test]
fn the_usage_of_a_stuck_unit_counts_in_what_each_landed_change_took() {
    let mut factory = Factory::new();
    let landed = lands(
        &mut factory,
        "Greet the world",
        10,
        &[Session(Reported(200_000, 700_000, 100_000))],
    );
    gets_stuck(
        &mut factory,
        "Never lands",
        20,
        &[
            Session(Reported(300_000, 1_000_000, 200_000)),
            Session(Reported(300_000, 1_000_000, 200_000)),
        ],
    );
    let shown = factory.summary(None);
    assert_eq!(
        shown.per_landed_change,
        Some(PerLandedChange {
            sessions: 3.0,
            usage_unknown: 0,
            tokens: Some(4_000_000),
            input_tokens: Some(800_000),
            cached_input_tokens: Some(2_700_000),
            output_tokens: Some(500_000),
        }),
        "Divide everything spent by the changes that landed, not only what the landed units used"
    );
    assert_eq!(shown.landed.len(), 1);
    assert_eq!(shown.landed[0].unit, landed);
    assert_eq!(shown.by_place.landed.tokens, Some(1_000_000));
    assert_eq!(shown.by_place.ended_without_landing.tokens, Some(3_000_000));
    let human = shown.human();
    assert!(
        human.starts_with("per landed change: 3 sessions and 4,000,000 tokens (in 800,000, cached 2,700,000, out 500,000)\n")
            && human.contains(&format!("landed: 1 change\n  Greet the world ({landed})\n")),
        "{human}"
    );
}

#[test]
fn what_was_spent_is_split_by_where_it_went_and_by_step() {
    let mut factory = Factory::new();
    let steps = [
        Session(Reported(1, 10, 100)),
        Ran("check"),
        Session(Reported(2, 20, 200)),
        Review(Reported(4, 40, 400)),
    ];
    lands(&mut factory, "Greet the world", 10, &steps);
    lands(&mut factory, "Greet the moon", 15, &[]);
    gets_stuck(&mut factory, "Never lands", 20, &steps[..1]);
    let open = factory.adds("Still going");
    factory.attempts(open, 30, &steps[..3]);
    let shown = factory.summary(None);
    assert_eq!(shown.by_place.landed, spent(3, 7, 70, 700));
    assert_eq!(shown.by_place.ended_without_landing, spent(1, 1, 10, 100));
    assert_eq!(shown.by_place.in_flight, spent(2, 3, 30, 300));
    assert_eq!(shown.by_step.implementation, spent(3, 3, 30, 300));
    assert_eq!(shown.by_step.repair, spent(2, 4, 40, 400));
    assert_eq!(shown.by_step.review, spent(1, 4, 40, 400));
    assert_eq!(shown.spent, spent(6, 11, 110, 1100));
    let per_change = shown.per_landed_change.unwrap();
    assert_eq!((per_change.sessions, per_change.tokens), (3.0, Some(611)));
}

#[test]
fn with_nothing_landed_it_says_so_shows_what_was_spent_and_gives_no_ratio() {
    let mut factory = Factory::new();
    gets_stuck(
        &mut factory,
        "Never lands",
        20,
        &[Session(Reported(1_000, 2_000, 3_000))],
    );
    let shown = factory.summary(None);
    let human = shown.human();
    assert!(
        human.starts_with("nothing landed, so nothing can be given per landed change\n")
            && human.contains("6,000"),
        "{human}"
    );
    let json = serde_json::to_value(&shown).unwrap();
    assert!(json.get("per_landed_change").is_none(), "{json}");
    assert_eq!(json["landed"], json!([]));
    assert_eq!(json["spent"]["tokens"], 6_000);
}

#[test]
fn sessions_with_unknown_usage_are_counted_beside_each_figure_that_includes_them() {
    let mut factory = Factory::new();
    lands(
        &mut factory,
        "Greet the world",
        10,
        &[Session(Reported(1_000, 1_000, 1_000)), Review(Unreported)],
    );
    let open = factory.adds("Still going");
    factory.attempts(
        open,
        20,
        &[Session(Partial(500, 500, 500)), SessionInFlight],
    );
    let shown = factory.summary(None);
    let human = shown.human();
    assert!(
        human.starts_with("per landed change: 4 sessions and at least 4,500 tokens (in at least 1,500, cached at least 1,500, out at least 1,500; 3 sessions have unknown usage)\n"),
        "{human}"
    );
    let cells = |name: &str| -> Vec<String> {
        let line = human.lines().find(|line| line.ends_with(name)).unwrap();
        line.split("  ")
            .map(str::trim)
            .filter(|cell| !cell.is_empty())
            .map(String::from)
            .collect()
    };
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(json["per_landed_change"]["usage_unknown"], 3);
    assert_eq!(json["per_landed_change"]["tokens"], 4_500);
    for (row, part, sessions, unknown, tokens, in_words) in [
        (
            "units that landed",
            &json["by_place"]["landed"],
            2,
            1,
            json!(3_000),
            "at least 3,000",
        ),
        (
            "in flight",
            &json["by_place"]["in_flight"],
            2,
            2,
            json!(1_500),
            "at least 1,500",
        ),
        (
            "ended without landing",
            &json["by_place"]["ended_without_landing"],
            0,
            0,
            json!(0),
            "0",
        ),
        (
            "everything spent",
            &json["spent"],
            4,
            3,
            json!(4_500),
            "at least 4,500",
        ),
        (
            "implementation",
            &json["by_step"]["implementation"],
            3,
            2,
            json!(4_500),
            "at least 4,500",
        ),
        ("repair", &json["by_step"]["repair"], 0, 0, json!(0), "0"),
        (
            "review",
            &json["by_step"]["review"],
            1,
            1,
            Value::Null,
            "unknown",
        ),
    ] {
        assert_eq!(part["sessions"], sessions, "{row}");
        assert_eq!(part["usage_unknown"], unknown, "{row}");
        assert_eq!(part["tokens"], tokens, "{row}");
        let cells = cells(row);
        assert_eq!(cells[0], sessions.to_string(), "{human}");
        assert_eq!(cells[1], in_words, "{human}");
        assert_eq!(cells[5], unknown.to_string(), "{human}");
    }
}

#[test]
fn since_takes_what_landed_and_what_was_spent_in_the_period() {
    let mut factory = Factory::new();
    let one = Session(Reported(1, 1, 1));
    lands(&mut factory, "Landed before", 10, &[one, one]);
    gets_stuck(&mut factory, "Stuck before", 20, &[one, SessionInFlight]);
    let open = factory.adds("Still going");
    factory.attempts(open, 30, &[one, SessionInFlight]);
    factory.seconds_a_step_takes = 50;
    let across = lands(&mut factory, "Landed after", 60, &[one]);
    let shown = factory.summary(Some(at(100)));
    assert!(shown.landed.is_empty());
    assert_eq!(
        shown.by_place.landed,
        spent(1, 1, 1, 1),
        "A session counts in the period it ended in"
    );
    assert_eq!(shown.by_place.in_flight.sessions, 1);
    assert_eq!(shown.by_place.in_flight.usage_unknown, 1);
    assert_eq!(shown.by_place.ended_without_landing, Spent::default());
    assert!(
        shown
            .human()
            .starts_with("nothing landed since 2027-01-15 08:01 UTC, so"),
        "{}",
        shown.human()
    );
    let earlier = factory.summary(Some(at(60)));
    assert_eq!(earlier.landed.len(), 1);
    assert_eq!(earlier.landed[0].unit, across);
    assert_eq!(earlier.per_landed_change.unwrap().sessions, 2.0);
}
