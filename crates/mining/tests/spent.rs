#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use lane::{CHECK_STEP, OWNER_PR_PROBE, PR_PROBE, REVIEW_STEP, SESSION_STEP};
use mining::{Part, Parts, UnitSpent, unit_spent};
use serde_json::json;
use store::Store;
use strum::IntoEnumIterator as _;
use tracker::{
    BuildWait, CandidateId, HandOff, LanderTakes, LaneWaits, On, QuestionId, QuestionRef, RoomWait,
    Tracker, WAIT_STEP, WaitInput, WaitsOn,
};
use wf::{Scope, Scopes, SignedDuration, Timestamp, UnitId};

const LANE: &str = "lane-1";
const MINUTE_MS: i64 = 60_000;

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

struct History {
    _state: tempfile::TempDir,
    store: Store,
    unit: UnitId,
    seq: i64,
    scopes: Option<Scopes>,
}

impl History {
    fn new() -> History {
        let state = tempfile::tempdir().unwrap();
        let mut store =
            Store::open(&state.path().join(wf::DATABASE_FILE), uuid::Uuid::nil()).unwrap();
        let unit = Tracker::new(&mut store)
            .add("Greet the world", "", "issue", at(-30))
            .unwrap();
        History {
            _state: state,
            store,
            unit,
            seq: 0,
            scopes: None,
        }
    }

    fn tracker(&mut self) -> Tracker<'_> {
        Tracker::new(&mut self.store)
    }

    fn claim(&mut self, minute: i64) {
        self.tracker()
            .claim(LANE, SignedDuration::from_hours(9), at(minute))
            .unwrap()
            .unwrap();
    }

    fn step(&mut self, attempt: u32, kind: &str, from: i64, until: Option<i64>) {
        self.step_given(attempt, kind, "{}", from, until);
    }

    fn step_given(&mut self, attempt: u32, kind: &str, input: &str, from: i64, until: Option<i64>) {
        self.seq += 1;
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![self.unit.0, attempt, self.seq, kind, input, at(from).as_millisecond()],
        )
        .unwrap();
        if let Some(until) = until {
            sql.execute(
                "UPDATE effect SET result = '{}', ended_at = ?2 WHERE id = ?1",
                rusqlite::params![sql.last_insert_rowid(), at(until).as_millisecond()],
            )
            .unwrap();
        }
    }

    fn waits(&mut self, attempt: u32, on: Vec<On>, from: i64, until: Option<i64>) {
        let input = serde_json::to_string(&WaitInput {
            on,
            wake_on_stalled: false,
            give_up_after: None,
        })
        .unwrap();
        self.step_given(attempt, WAIT_STEP, &input, from, until);
        let unit = self.unit;
        self.tracker()
            .suspend(unit, attempt, "waits", at(from))
            .unwrap();
        if let Some(until) = until {
            self.store
                .sql()
                .unwrap()
                .execute_batch(&format!(
                    "INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor, detail)
                     VALUES ('unit', {unit}, {}, 'waiting', 'resume', 'claimed', '{LANE}', json_object('attempt', {attempt}));
                     UPDATE unit SET state = 'claimed', holder = '{LANE}', lease_until = {} WHERE id = {unit}",
                    at(until).as_millisecond(),
                    at(until + 600).as_millisecond(),
                ))
                .unwrap();
        }
    }

    fn waits_for_room(&mut self, attempt: u32, from: i64, until: Option<i64>) {
        let wait = RoomWait {
            unit: self.unit,
            attempt,
            memory: Some(1),
            slots: Vec::new(),
            why: String::from("no room"),
        };
        let mut waits = LaneWaits::new(&mut self.store);
        waits.waits_for_room(LANE, &wait, || at(from)).unwrap();
        if let Some(until) = until {
            assert!(waits.end(LANE, WaitsOn::Room, || at(until)).unwrap());
        }
    }

    fn pauses(&mut self, lane: &str, from: i64, until: i64) {
        let mut waits = LaneWaits::new(&mut self.store);
        waits
            .paused_for_usage(lane, at(until), "5% is left", || at(from))
            .unwrap();
        assert!(waits.end(lane, WaitsOn::Usage, || at(until)).unwrap());
    }

    fn lander_takes(&mut self, scope: Option<&str>, handed: i64, taken: i64) -> CandidateId {
        let unit = self.unit;
        let hand_off = HandOff {
            commit: String::from("c"),
            base: String::from("b"),
            checked: json!([]),
            checks: json!([]),
            scope: scope.map(String::from),
        };
        let (_, candidate) = self
            .tracker()
            .hand_off(unit, 1, &hand_off, at(handed))
            .unwrap();
        self.tracker()
            .take(at(taken), None, &LanderTakes::Every)
            .unwrap()
            .unwrap();
        candidate
    }

    fn spent(&mut self, now: i64) -> UnitSpent {
        let unit = self.unit;
        let unit = self.tracker().show(unit).unwrap().0;
        let spent = unit_spent(
            self.store.sql().unwrap(),
            &unit,
            self.scopes.as_ref(),
            at(now),
        )
        .unwrap();
        assert_eq!(spent.parts.sum(), spent.wall_ms, "{spent:?}");
        for attempt in &spent.attempts {
            assert_eq!(attempt.parts.sum(), attempt.wall_ms, "{attempt:?}");
        }
        spent
    }
}

fn minutes(parts: &Parts) -> Vec<(Part, i64)> {
    use Part::*;
    [
        Sessions,
        Checks,
        Reviews,
        OtherSteps,
        Room,
        Build,
        Usage,
        Github,
        Owner,
        JobUnitOrTime,
        ToLand,
        BetweenAttempts,
        Unaccounted,
    ]
    .into_iter()
    .map(|part| (part, parts.of(part)))
    .filter(|(_, ms)| *ms != 0)
    .map(|(part, ms)| (part, ms / MINUTE_MS))
    .collect()
}

fn probe(name: &str) -> On {
    On::Probe {
        name: name.to_owned(),
        arg: String::from("7@abc"),
    }
}

#[test]
fn a_wait_for_room_inside_a_session_is_taken_out_of_it_so_the_parts_add_up_to_the_wall_time() {
    let mut history = History::new();
    history.claim(0);
    history.step(1, SESSION_STEP, 0, Some(60));
    history.waits_for_room(1, 5, Some(15));
    history.step(1, CHECK_STEP, 60, Some(80));
    history.waits(1, vec![probe(PR_PROBE)], 80, Some(170));
    let unit = history.unit;
    history
        .tracker()
        .release(unit, 1, "the tip moved", at(170))
        .unwrap();
    history.claim(185);
    history.step(2, REVIEW_STEP, 185, Some(195));
    history
        .tracker()
        .finish(unit, 2, "landed", at(195))
        .unwrap();
    let spent = history.spent(9_999);

    let rows_added_up: i64 = history
        .store
        .sql()
        .unwrap()
        .query_row(
            "SELECT (SELECT sum(ended_at - started_at) FROM effect)
                  + (SELECT sum(ended_at - started_at) FROM lane_wait) + 15 * 60000",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows_added_up - spent.wall_ms, 10 * MINUTE_MS);
    assert_eq!(spent.wall_ms, 195 * MINUTE_MS);
    assert_eq!(
        minutes(&spent.attempts[0].parts),
        [
            (Part::Sessions, 50),
            (Part::Checks, 20),
            (Part::Room, 10),
            (Part::Github, 90),
            (Part::BetweenAttempts, 15),
        ]
    );
    assert_eq!(minutes(&spent.attempts[1].parts), [(Part::Reviews, 10)]);
    assert!(spent.ended && spent.still_running.is_none(), "{spent:?}");
    let human = spent.human();
    assert_eq!(
        human,
        "Greet the world (unit 1) is done: 3h 15m from its first claim to its end

TIME                     ATTEMPT 1  ATTEMPT 2  TOTAL
sessions                 50m        0s         50m
checks                   20m        0s         20m
reviews                  0s         10m        10m
waiting for room         10m        0s         10m
waiting on GitHub        1h 30m     0s         1h 30m
queued between attempts  15m        0s         15m
wall time                3h 5m      10m        3h 15m"
    );
}

#[test]
fn a_step_still_running_is_counted_to_now_and_marked() {
    let mut history = History::new();
    history.claim(0);
    history.step(1, CHECK_STEP, 0, Some(10));
    history.step(1, SESSION_STEP, 10, None);
    history.waits_for_room(1, 30, None);
    let spent = history.spent(35);
    assert_eq!(
        minutes(&spent.parts),
        [(Part::Sessions, 20), (Part::Checks, 10), (Part::Room, 5)]
    );
    let running = spent.still_running.clone().unwrap();
    assert_eq!(
        (running.step.as_str(), running.part, running.since),
        (SESSION_STEP, Part::Sessions, at(10))
    );
    assert!(!spent.ended);
    let human = spent.human();
    assert!(
        human.contains("is claimed: 35m from its first claim to now")
            && human.contains("20m, still running")
            && human.ends_with(&format!(
                "Its session step has run since {} and is counted to now.",
                at(10)
            )),
        "{human}"
    );
}

#[test]
fn a_unit_never_claimed_says_so() {
    let mut history = History::new();
    let spent = history.spent(60);
    assert_eq!(spent.human(), "Greet the world (unit 1) was never claimed");
    assert!(spent.attempts.is_empty() && spent.wall_ms == 0);
}

#[test]
fn a_wait_counts_under_the_owner_first_then_github_then_the_rest() {
    let question = On::Question(QuestionRef::Id(QuestionId(4)));
    for (on, part) in [
        (vec![probe(PR_PROBE)], Part::Github),
        (vec![probe(OWNER_PR_PROBE)], Part::Owner),
        (vec![question.clone()], Part::Owner),
        (vec![On::Time(at(9)), question], Part::Owner),
        (vec![On::Time(at(9)), probe(PR_PROBE)], Part::Github),
        (vec![On::Unit(UnitId(3))], Part::JobUnitOrTime),
        (vec![On::Job(wf::JobId(3))], Part::JobUnitOrTime),
        (vec![probe("crate-published")], Part::JobUnitOrTime),
    ] {
        let mut history = History::new();
        history.claim(0);
        history.waits(1, on.clone(), 0, None);
        let spent = history.spent(30);
        assert_eq!(minutes(&spent.parts), [(part, 30)], "{on:?}");
        assert_eq!(spent.still_running.unwrap().part, part);
    }
}

#[test]
fn time_stuck_or_parked_is_the_owners_in_the_attempt_before_it() {
    let mut history = History::new();
    let unit = history.unit;
    history.claim(0);
    history.step(1, SESSION_STEP, 0, Some(10));
    history
        .tracker()
        .escalate(unit, 1, "cannot", at(10))
        .unwrap();
    history.tracker().park(unit, "later", at(20)).unwrap();
    history.tracker().unpark(unit, "now", at(40)).unwrap();
    history.claim(45);
    history
        .tracker()
        .escalate(unit, 2, "cannot", at(45))
        .unwrap();
    let spent = history.spent(50);
    assert_eq!(
        minutes(&spent.attempts[0].parts),
        [
            (Part::Sessions, 10),
            (Part::Owner, 30),
            (Part::BetweenAttempts, 5)
        ]
    );
    assert_eq!(minutes(&spent.attempts[1].parts), [(Part::Owner, 5)]);
}

#[test]
fn a_step_that_never_ended_counts_until_the_next_one_or_the_end_of_its_attempt() {
    let mut history = History::new();
    let unit = history.unit;
    history.claim(0);
    history.step(1, "push", 0, None);
    history.step(1, CHECK_STEP, 10, Some(20));
    history.step(1, SESSION_STEP, 25, None);
    history.tracker().release(unit, 1, "gone", at(40)).unwrap();
    history.claim(50);
    let spent = history.spent(53);
    assert_eq!(
        minutes(&spent.parts),
        [
            (Part::Sessions, 15),
            (Part::Checks, 10),
            (Part::OtherSteps, 10),
            (Part::BetweenAttempts, 10),
            (Part::Unaccounted, 8),
        ]
    );
    assert_eq!(spent.still_running, None);
}

#[test]
fn a_pause_for_usage_counts_only_where_it_kept_the_units_own_lane_from_a_session() {
    let mut history = History::new();
    history.claim(0);
    history.step(1, CHECK_STEP, 0, Some(10));
    history.step(1, SESSION_STEP, 10, Some(60));
    history.pauses(LANE, 5, 30);
    history.pauses("lane-2", 40, 50);
    let spent = history.spent(60);
    assert_eq!(
        minutes(&spent.parts),
        [(Part::Sessions, 30), (Part::Checks, 10), (Part::Usage, 20)]
    );
}

fn scopes(named: &[&str]) -> Scopes {
    let scopes = named
        .iter()
        .map(|name| Scope::new(name, [format!("{name}/**")]).unwrap())
        .chain([Scope::shared(["*"]).unwrap()])
        .collect();
    Scopes::new(scopes, |_| String::from(wf::SHARED_SCOPE)).unwrap()
}

#[test]
fn a_pause_for_usage_in_a_landing_counts_only_for_the_lander_that_took_the_unit() {
    let both = || Some(scopes(&["zelda", "link"]));
    for (scopes, handed_scope, lander) in [
        (both(), Some("zelda"), "lander.zelda"),
        (both(), Some(wf::SHARED_SCOPE), "lander"),
        (Some(scopes(&["link"])), Some("zelda"), "lander"),
        (None, Some("zelda"), "lander"),
        (None, None, "lander"),
    ] {
        let mut history = History::new();
        history.scopes = scopes;
        history.claim(0);
        history.step(1, SESSION_STEP, 0, Some(10));
        history.lander_takes(handed_scope, 10, 10);
        history.step(1, REVIEW_STEP, 10, Some(140));
        history.pauses(lander, 10, 130);
        for other in ["lander", "lander.zelda", "lander.link", LANE] {
            if other != lander {
                history.pauses(other, 125, 138);
            }
        }
        let spent = history.spent(140);
        assert_eq!(
            minutes(&spent.parts),
            [
                (Part::Sessions, 10),
                (Part::Reviews, 10),
                (Part::Usage, 120)
            ],
            "{handed_scope:?} taken by {lander}"
        );
    }
}

#[test]
fn a_pause_still_open_at_a_recall_counts_until_the_lander_notices_the_recall() {
    let mut history = History::new();
    let unit = history.unit;
    history.scopes = Some(scopes(&["zelda"]));
    history.claim(0);
    let candidate = history.lander_takes(Some("zelda"), 0, 0);
    history.step(1, REVIEW_STEP, 0, None);
    history.pauses("lander.zelda", 0, 30);
    history.tracker().recall(unit, "not yet", at(20)).unwrap();
    history
        .tracker()
        .stop(unit, candidate, "recalled", at(30))
        .unwrap();
    let spent = history.spent(30);
    assert_eq!(minutes(&spent.parts), [(Part::Usage, 30)]);
}

#[test]
fn a_wait_for_a_build_and_the_wait_for_the_lander_have_parts_of_their_own() {
    let mut history = History::new();
    let unit = history.unit;
    history.claim(0);
    history.step(1, "build", 0, Some(20));
    let wait = BuildWait {
        unit,
        attempt: 1,
        why: String::from("another lane builds it"),
    };
    let mut waits = LaneWaits::new(&mut history.store);
    waits.waits_for_build(LANE, &wait, || at(5)).unwrap();
    assert!(waits.end(LANE, WaitsOn::Build, || at(12)).unwrap());
    let candidate = history.lander_takes(None, 20, 50);
    history.step(1, "push", 50, Some(52));
    history
        .tracker()
        .land(unit, candidate, "c", at(52))
        .unwrap();
    let spent = history.spent(99);
    assert_eq!(
        minutes(&spent.parts),
        [(Part::OtherSteps, 15), (Part::Build, 7), (Part::ToLand, 30)]
    );
}

#[test]
fn the_json_names_every_part_in_milliseconds() {
    let mut history = History::new();
    history.claim(0);
    history.step(1, SESSION_STEP, 0, None);
    let json = serde_json::to_value(history.spent(1)).unwrap();
    assert_eq!(json["title"], "Greet the world");
    assert_eq!(json["still_running"]["part"], "sessions");
    let parts = json["attempts"][0]["parts"].as_object().unwrap();
    let every_part: BTreeSet<String> = Part::iter()
        .map(|part| format!("{}_ms", json!(part).as_str().unwrap()))
        .collect();
    assert_eq!(
        parts.keys().cloned().collect::<BTreeSet<String>>(),
        every_part
    );
    assert_eq!(parts["sessions_ms"], 60_000);
    assert_eq!(parts["room_ms"], 0);
}
