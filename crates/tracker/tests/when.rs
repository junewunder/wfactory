#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{
    ClaimRules, Foreseen, HandOff, HeldByLevel, LaneWaits, NewQuestion, On, Only, QuestionRef,
    Runs, StopTime, Tracker, UnitId, Up, WaitInput, When,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_hours(1000);
const LENGTHS: [i64; 20] = [
    11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71, 73, 79, 83, 89,
];
const NOW: i64 = 10_000;

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

struct Factory {
    _dir: tempfile::TempDir,
    store: Store,
}

impl Factory {
    fn new() -> Factory {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        Factory { _dir: dir, store }
    }

    fn with_finished(lengths: &[i64]) -> Factory {
        let mut factory = Factory::new();
        for minutes in lengths {
            factory.finished("unit", *minutes);
        }
        factory
    }

    fn tracker(&mut self) -> Tracker<'_> {
        Tracker::new(&mut self.store)
    }

    fn queued(&mut self, kind: &str) -> UnitId {
        self.tracker().add("a unit", "", kind, at(0)).unwrap()
    }

    fn claimed(&mut self, holder: &str, minute: i64) -> (UnitId, u32) {
        let claim = self
            .tracker()
            .claim(holder, TTL, at(minute))
            .unwrap()
            .unwrap();
        (claim.unit.id, claim.attempt)
    }

    fn finished(&mut self, kind: &str, minutes: i64) {
        let id = self.queued(kind);
        let claim = self
            .tracker()
            .take_unit(id, "lane-1", TTL, at(0))
            .unwrap()
            .unwrap();
        self.tracker()
            .finish(id, claim.attempt, "", at(minutes))
            .unwrap();
    }

    fn suspended(&mut self, holder: &str, minute: i64, on: Vec<On>) -> UnitId {
        let (id, attempt) = self.claimed(holder, minute);
        let input = WaitInput {
            on,
            wake_on_stalled: false,
            give_up_after: None,
        };
        let change = self.store.change().unwrap();
        change
            .sql()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 0, ?3, ?4, ?5)",
                rusqlite::params![
                    id.0,
                    attempt,
                    tracker::WAIT_STEP,
                    serde_json::to_string(&input).unwrap(),
                    at(minute).as_millisecond()
                ],
            )
            .unwrap();
        change.commit().unwrap();
        self.tracker()
            .suspend(id, attempt, "waits", at(minute))
            .unwrap();
        id
    }

    fn up(&mut self, up: Up) {
        Runs::new(&mut self.store).up(&up, at(NOW)).unwrap();
    }

    fn lanes(&mut self, lanes: u32) {
        self.up(Up {
            lanes: Some(lanes),
            ..Up::default()
        });
    }

    fn paused(&mut self, lane: &str, minutes: i64) {
        LaneWaits::new(&mut self.store)
            .paused_for_usage(lane, at(NOW + minutes), "the limit", || at(NOW))
            .unwrap();
    }

    fn when_under(&mut self, asked: &[UnitId], rules: ClaimRules) -> When {
        let rules = ClaimRules {
            in_order: self.tracker().list(None).unwrap(),
            ..rules
        };
        self.tracker().when(asked, &rules, at(NOW)).unwrap()
    }

    fn when(&mut self, asked: &[UnitId]) -> When {
        self.when_under(asked, ClaimRules::default())
    }

    fn foreseen(&mut self, unit: UnitId) -> Foreseen {
        self.when(&[unit]).units.remove(0).foreseen
    }

    fn waits_on(&mut self, unit: UnitId) -> Vec<String> {
        match self.foreseen(unit) {
            Foreseen::WaitsOn { on } => on,
            other => panic!("{other:?} names nothing it waits on"),
        }
    }
}

fn by(half: i64, nine_in_ten: i64) -> Foreseen {
    Foreseen::By {
        half: at(NOW + half),
        nine_in_ten: Some(at(NOW + nine_in_ten)),
    }
}

fn minutes_of(foreseen: &Foreseen) -> (i64, i64) {
    match foreseen {
        Foreseen::By {
            half,
            nine_in_ten: Some(nine_in_ten),
        } => (
            half.duration_since(at(NOW)).as_mins(),
            nine_in_ten.duration_since(at(NOW)).as_mins(),
        ),
        other => panic!("{other:?} gives no two times"),
    }
}

fn share(mut ends: Vec<i64>, tenths: usize) -> i64 {
    ends.sort_unstable();
    ends[(ends.len() * tenths).div_ceil(10) - 1]
}

fn third_of_three_over_two_lanes() -> Vec<i64> {
    let mut ends = Vec::new();
    for first in LENGTHS {
        for second in LENGTHS {
            for third in LENGTHS {
                ends.push(first.min(second) + third);
            }
        }
    }
    ends
}

#[test]
fn the_first_and_the_last_of_the_queue_match_a_count_of_every_way_it_can_go() {
    let mut factory = Factory::with_finished(&LENGTHS);
    let queue = [
        factory.queued("unit"),
        factory.queued("unit"),
        factory.queued("unit"),
    ];
    factory.lanes(2);
    let when = factory.when(&queue);
    assert_eq!((when.lanes, when.units[0].finished), (2, LENGTHS.len()));
    assert_eq!(
        when.units[0].foreseen,
        by(share(LENGTHS.to_vec(), 5), share(LENGTHS.to_vec(), 9))
    );
    let every_way = third_of_three_over_two_lanes();
    let counted = (share(every_way.clone(), 5), share(every_way, 9));
    let played = minutes_of(&when.units[2].foreseen);
    assert!(
        (played.0 - counted.0).abs() <= 2 && (played.1 - counted.1).abs() <= 2,
        "played {played:?}, counted {counted:?}"
    );
    assert_eq!(when, factory.when(&queue), "the same state says the same");
    let together = when.together.unwrap();
    assert_eq!(together.units, 3);
    let together = minutes_of(&together.foreseen);
    assert!(
        together.0 >= played.0 && together.1 >= played.1,
        "all three are done no sooner than the last: {together:?}, {played:?}"
    );
}

#[test]
fn a_unit_that_took_several_attempts_counts_from_its_first_claim_not_its_last() {
    let mut factory = Factory::new();
    for _ in 0..5 {
        factory.queued("unit");
        let (id, first) = factory.claimed("lane-1", 0);
        factory.tracker().release(id, first, "", at(100)).unwrap();
        let (id, second) = factory.claimed("lane-1", 150);
        factory.tracker().finish(id, second, "", at(160)).unwrap();
    }
    assert_eq!(
        tracker::median_finished_attempt(factory.store.sql().unwrap(), "unit").unwrap(),
        Some(SignedDuration::from_mins(10)),
        "the length of the attempt that finished is far too short"
    );
    let first = factory.queued("unit");
    let second = factory.queued("unit");
    factory.lanes(1);
    let when = factory.when(&[first, second]);
    assert_eq!(when.units[0].foreseen, by(160, 160));
    assert_eq!(
        when.units[1].foreseen,
        by(110 + 160, 110 + 160),
        "its lane works 110 of those minutes and is free for the next while the unit is queued again"
    );
}

#[test]
fn fewer_than_five_finished_units_of_a_kind_give_no_time() {
    let mut factory = Factory::with_finished(&LENGTHS);
    for _ in 0..4 {
        factory.finished("rare", 10);
    }
    let rare = factory.queued("rare");
    let needs_it = factory.queued("unit");
    let behind_it = factory.queued("unit");
    factory
        .tracker()
        .need(needs_it, &On::Unit(rare), at(0))
        .unwrap();
    factory.lanes(1);
    let when = factory.when(&[rare, behind_it]);
    assert_eq!(when.units[0].finished, 4);
    assert_eq!(
        when.units[0].foreseen,
        Foreseen::TooLittleToGoBy { needed: 5 }
    );
    assert!(minutes_of(&when.units[1].foreseen).0 > share(LENGTHS.to_vec(), 5));
    assert_eq!(when.played_at_every_kinds_length, ["rare"]);
    assert_eq!(
        factory.waits_on(needs_it),
        [format!(
            "\"a unit\" (unit {rare}, queued), and only 4 units of its kind rare have finished, too few to tell when it ends"
        )]
    );
    factory.finished("rare", 10);
    assert!(matches!(factory.foreseen(rare), Foreseen::By { .. }));
}

#[test]
fn a_unit_that_waits_on_an_answer_or_on_one_that_does_has_no_time_but_what_it_waits_on() {
    let mut factory = Factory::with_finished(&LENGTHS);
    let asks = factory.queued("unit");
    let needs_it = factory.queued("unit");
    let free = factory.queued("unit");
    let question = NewQuestion {
        title: "Which colour?",
        detail: "",
        name: Some("colour"),
        options: &[],
        default: None,
        asked_by: None,
        blocks: &[asks],
        default_after: None,
    };
    factory.tracker().add_question(&question, at(0)).unwrap();
    factory
        .tracker()
        .need(needs_it, &On::Unit(asks), at(0))
        .unwrap();
    factory.lanes(1);
    assert_eq!(
        factory.waits_on(asks),
        ["\"Which colour?\" (q:colour, open)"]
    );
    assert_eq!(
        factory.waits_on(needs_it),
        [format!(
            "\"a unit\" (unit {asks}, queued), which waits on \"Which colour?\" (q:colour, open)"
        )]
    );
    let alone = by(share(LENGTHS.to_vec(), 5), share(LENGTHS.to_vec(), 9));
    assert_eq!(
        factory.foreseen(free),
        alone,
        "a lane passes over what waits"
    );
    let reference = QuestionRef::Name(String::from("colour"));
    factory
        .tracker()
        .answer(&reference, None, "blue", at(NOW))
        .unwrap();
    assert_eq!(factory.foreseen(asks), alone);
    let after_it = minutes_of(&factory.foreseen(needs_it));
    assert!(after_it.0 > minutes_of(&alone).0, "{after_it:?}");
}

#[test]
fn a_unit_at_rest_says_so_and_so_does_one_that_needs_it() {
    let mut factory = Factory::with_finished(&LENGTHS);
    let parked = factory.queued("unit");
    let needs_it = factory.queued("unit");
    factory
        .tracker()
        .need(needs_it, &On::Unit(parked), at(0))
        .unwrap();
    factory.tracker().park(parked, "", at(0)).unwrap();
    factory.lanes(1);
    assert!(matches!(
        factory.foreseen(parked),
        Foreseen::AtRest { state } if state == machines::unit::State::Parked
    ));
    assert_eq!(
        factory.waits_on(needs_it),
        [format!("\"a unit\" (unit {parked}, parked)")]
    );
}

#[test]
fn a_need_on_a_time_holds_the_unit_until_then() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let unit = factory.queued("unit");
    factory
        .tracker()
        .need(unit, &On::Time(at(NOW + 500)), at(0))
        .unwrap();
    factory.lanes(1);
    assert_eq!(factory.foreseen(unit), by(530, 530));
}

#[test]
fn a_unit_at_work_has_what_is_left_and_the_next_waits_for_its_lane() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let at_work = factory.queued("unit");
    let next = factory.queued("unit");
    assert_eq!(factory.claimed("lane-1", NOW - 20).0, at_work);
    factory.lanes(1);
    assert_eq!(factory.foreseen(at_work), by(10, 10));
    assert_eq!(factory.foreseen(next), by(40, 40));
}

#[test]
fn the_order_the_lanes_claim_in_is_the_order_played() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let older = factory.queued("unit");
    let urgent = factory.queued("unit");
    factory.tracker().prioritize(urgent, 1, at(0)).unwrap();
    factory.lanes(1);
    assert_eq!(factory.foreseen(urgent), by(30, 30));
    assert_eq!(factory.foreseen(older), by(60, 60));
}

#[test]
fn only_a_lane_that_takes_the_kind_and_the_labels_brings_a_unit_forward() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let unit = factory.queued("unit");
    assert_eq!(factory.foreseen(unit), Foreseen::NoLaneTakesIt);
    factory.lanes(1);
    let other_kinds = ClaimRules {
        kinds_by_lane: BTreeMap::from([(1, vec![String::from("review")])]),
        ..ClaimRules::default()
    };
    assert_eq!(
        factory.when_under(&[unit], other_kinds).units[0].foreseen,
        Foreseen::NoLaneTakesIt
    );
    assert_eq!(factory.foreseen(unit), by(30, 30));
    factory.up(Up {
        only: Only::Labels(vec![String::from("docs")]),
        ..Up::default()
    });
    assert_eq!(factory.foreseen(unit), Foreseen::NoLaneTakesIt);
}

#[test]
fn what_no_lane_would_claim_before_the_stop_time_has_no_time() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let first = factory.queued("unit");
    let second = factory.queued("unit");
    factory.up(Up {
        lanes: Some(1),
        until: StopTime::At(at(NOW + 50)),
        ..Up::default()
    });
    let rules = ClaimRules {
        expected: BTreeMap::from([(String::from("unit"), SignedDuration::from_mins(30))]),
        ..ClaimRules::default()
    };
    let when = factory.when_under(&[first, second], rules);
    assert_eq!(when.units[0].foreseen, by(30, 30));
    assert_eq!(
        when.units[1].foreseen,
        Foreseen::NotBeforeTheRunStops {
            until: Some(at(NOW + 50))
        }
    );
    assert_eq!(when.together, None, "only one of them has a time");
}

#[test]
fn only_units_with_a_time_are_taken_together() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let queue = [
        factory.queued("unit"),
        factory.queued("unit"),
        factory.queued("unit"),
    ];
    factory.up(Up {
        lanes: Some(1),
        until: StopTime::At(at(NOW + 50)),
        ..Up::default()
    });
    let when = factory.when(&queue);
    assert_eq!(when.units[1].foreseen, by(60, 60));
    assert!(matches!(
        when.units[2].foreseen,
        Foreseen::NotBeforeTheRunStops { .. }
    ));
    let together = when.together.unwrap();
    assert_eq!((together.units, together.foreseen), (2, by(60, 60)));
}

#[test]
fn a_lane_paused_for_usage_claims_nothing_queued_until_its_pause_ends() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let first = factory.queued("unit");
    let second = factory.queued("unit");
    factory.lanes(1);
    factory.paused("lane-1", 300);
    assert_eq!(factory.foreseen(first), by(330, 330));
    assert_eq!(factory.foreseen(second), by(360, 360));
    factory.lanes(2);
    assert_eq!(
        factory.foreseen(second),
        by(60, 60),
        "the lane that is not paused takes both"
    );
    factory.up(Up {
        lanes: Some(1),
        until: StopTime::At(at(NOW + 200)),
        ..Up::default()
    });
    assert_eq!(
        factory.foreseen(first),
        Foreseen::NotBeforeTheRunStops {
            until: Some(at(NOW + 200))
        }
    );
}

fn at_levels(units: &[(UnitId, bool)]) -> HeldByLevel {
    let why = |held: bool| held.then(|| String::from("5% is left, under the level"));
    HeldByLevel {
        every_other: why(true),
        units: units
            .iter()
            .map(|(unit, held)| (*unit, why(*held)))
            .collect(),
        until: Some(at(NOW + 300)),
        ..HeldByLevel::default()
    }
}

#[test]
fn a_unit_its_own_level_lets_start_does_not_wait_for_the_lanes_pause_unless_nothing_may_start() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let first = factory.queued("unit");
    let urgent = factory.queued("unit");
    factory.lanes(1);
    let asked = [first, urgent];
    let mut foreseen = |why: &str, held_by_level: &HeldByLevel| {
        LaneWaits::new(&mut factory.store)
            .paused_for_usage("lane-1", at(NOW + 300), why, || at(NOW))
            .unwrap();
        let rules = ClaimRules {
            held_by_level: held_by_level.clone(),
            ..ClaimRules::default()
        };
        let when = factory.when_under(&asked, rules);
        when.units
            .into_iter()
            .map(|unit| unit.foreseen)
            .collect::<Vec<_>>()
    };
    let under_the_level = format!("claude: 5{}8%", tracker::LEFT_UNDER_LEVEL);
    let levels = at_levels(&[(urgent, false)]);
    assert_eq!(
        foreseen(&under_the_level, &levels),
        [by(330, 330), by(30, 30)]
    );
    let both_wait = [by(330, 330), by(360, 360)];
    let refused = HeldByLevel {
        paused_at_any_level: true,
        ..levels.clone()
    };
    assert_eq!(foreseen(&under_the_level, &refused), both_wait);
    assert_eq!(foreseen("the provider is out", &levels), both_wait);
}

#[test]
fn a_unit_held_by_its_level_starts_or_lands_once_the_window_resets_though_no_lane_is_paused() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let to_land = factory.queued("unit");
    let (_, attempt) = factory.claimed("lane-2", NOW);
    let hand_off = HandOff {
        commit: String::from("c1"),
        base: String::from("t0"),
        checked: serde_json::json!({}),
        checks: serde_json::json!([]),
        scope: None,
    };
    factory
        .tracker()
        .hand_off(to_land, attempt, &hand_off, at(NOW))
        .unwrap();
    let held = factory.queued("slow");
    let free = factory.queued("unit");
    for _ in 0..5 {
        factory.finished("slow", 30);
    }
    factory.lanes(1);
    let mut held_by_level = at_levels(&[(to_land, true)]);
    held_by_level.kinds = [(String::from("slow"), held_by_level.every_other.take())].into();
    let rules = ClaimRules {
        held_by_level,
        ..ClaimRules::default()
    };
    let when = factory.when_under(&[to_land, held, free], rules);
    let foreseen: Vec<_> = when.units.into_iter().map(|unit| unit.foreseen).collect();
    assert_eq!(foreseen, [by(330, 330), by(330, 330), by(30, 30)]);
}

#[test]
fn a_lane_paused_for_usage_still_resumes_a_session_whose_wait_is_over() {
    let mut factory = Factory::with_finished(&[30; 5]);
    factory.queued("unit");
    let resumed = factory.suspended("lane-1", NOW, vec![On::Time(at(NOW + 5))]);
    let queued = factory.queued("unit");
    factory.lanes(1);
    factory.paused("lane-1", 300);
    assert_eq!(factory.foreseen(resumed), by(35, 35));
    assert_eq!(factory.foreseen(queued), by(330, 330));
}

#[test]
fn an_issue_github_holds_back_waits_on_what_holds_it() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let new = tracker::NewUnit {
        title: "an issue",
        kind: "unit",
        ..tracker::NewUnit::default()
    };
    let unit = factory
        .tracker()
        .ensure("github:o/r#2", &new, at(0))
        .unwrap()
        .id();
    factory.lanes(1);
    let rules = ClaimRules {
        held_back: BTreeMap::from([(String::from("github:o/r#2"), String::from("#1 (open)"))]),
        ..ClaimRules::default()
    };
    assert_eq!(
        factory.when_under(&[unit], rules).units[0].foreseen,
        Foreseen::WaitsOn {
            on: vec![String::from("#1 (open)")]
        }
    );
}

#[test]
fn a_session_that_waits_is_foreseen_by_what_ends_its_wait_first() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let question = NewQuestion {
        title: "Which colour?",
        detail: "",
        name: Some("colour"),
        options: &[],
        default: None,
        asked_by: None,
        blocks: &[],
        default_after: None,
    };
    factory.tracker().add_question(&question, at(0)).unwrap();
    let colour = || On::Question(QuestionRef::Name(String::from("colour")));
    factory.queued("unit");
    let on_the_owner = factory.suspended("lane-1", NOW, vec![colour()]);
    factory.queued("unit");
    let on_the_first = factory.suspended("lane-1", NOW, vec![On::Unit(on_the_owner)]);
    factory.queued("unit");
    let on_either = factory.suspended("lane-1", NOW, vec![colour(), On::Time(at(NOW + 100))]);
    factory.lanes(1);
    let open = "q:1 \"Which colour?\" is open: answer or withdraw it";
    assert_eq!(factory.waits_on(on_the_owner), [open]);
    assert_eq!(
        factory.waits_on(on_the_first),
        [format!(
            "unit {on_the_owner} \"a unit\", which waits on {open}"
        )]
    );
    assert_eq!(factory.foreseen(on_either), by(130, 130));
}

#[test]
fn a_session_suspended_on_a_probe_has_what_is_left_unless_the_probe_waits_on_the_owner() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let probe = |name: &str| On::Probe {
        name: String::from(name),
        arg: String::from("foo@2.0"),
    };
    factory.queued("unit");
    let on_a_probe = factory.suspended("lane-1", NOW - 20, vec![probe("crate-published")]);
    factory.queued("unit");
    let on_the_owner = factory.suspended("lane-1", NOW - 20, vec![probe("owner-approves")]);
    let needs_it = factory.queued("unit");
    factory
        .tracker()
        .need(needs_it, &On::Unit(on_a_probe), at(0))
        .unwrap();
    let needs_a_probe = factory.queued("unit");
    factory
        .tracker()
        .need(needs_a_probe, &probe("crate-published"), at(0))
        .unwrap();
    factory.lanes(1);
    assert_eq!(factory.foreseen(on_a_probe), by(10, 10));
    assert_eq!(factory.foreseen(needs_it), by(40, 40));
    for (unit, name) in [
        (on_the_owner, "owner-approves"),
        (needs_a_probe, "crate-published"),
    ] {
        let on = factory.waits_on(unit);
        assert!(on.len() == 1 && on[0].contains(name), "{on:?}");
    }
}

#[test]
fn a_queued_unit_of_a_run_with_hours_is_foreseen_once_they_begin_and_a_resumed_one_before() {
    let mut factory = Factory::with_finished(&[30; 5]);
    factory.queued("unit");
    let resumed = factory.suspended("lane-1", NOW, vec![On::Time(at(NOW + 5))]);
    let queued = factory.queued("unit");
    let clock_time = |minutes: i64| {
        at(NOW + minutes)
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%H:%M")
            .to_string()
    };
    let hours = format!("{}-{}", clock_time(300), clock_time(600));
    factory.up(Up {
        lanes: Some(1),
        hours: tracker::ClaimHours::Within(hours.parse().unwrap()),
        ..Up::default()
    });
    assert_eq!(factory.foreseen(resumed), by(35, 35));
    assert_eq!(factory.foreseen(queued), by(330, 330));
}

#[test]
fn a_unit_kept_for_the_session_that_asked_has_no_time_and_takes_no_lanes_time() {
    let mut factory = Factory::with_finished(&[30; 5]);
    let key = "github:o/r#7";
    let filed = tracker::FiledAs {
        key: key.to_owned(),
        shown: String::from("Fold the map (#7)"),
    };
    let mut tracker = factory.tracker();
    tracker
        .begin_to_file_a_wish("a-session", "digest", at(0))
        .unwrap();
    tracker
        .wish_is_filed("a-session", "digest", &filed, at(0))
        .unwrap();
    let listed = [tracker::Outside::new(key, "Fold the map", "unit")];
    let claim = tracker
        .claim_outside("a-session", TTL, at(0), &listed)
        .unwrap()
        .unwrap();
    tracker
        .let_go(claim.unit.id, claim.attempt, "handed back", at(1))
        .unwrap();
    let after_it = factory.queued("unit");
    factory.lanes(1);
    let on = factory.waits_on(claim.unit.id);
    assert!(
        on.len() == 1 && on[0].contains("the session a-session"),
        "{on:?}"
    );
    assert_eq!(factory.foreseen(after_it), by(30, 30));
}
