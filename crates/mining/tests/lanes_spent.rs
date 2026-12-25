#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lane::{CHECK_STEP, SESSION_STEP};
use mining::{Idle, LaneParts, LanesSpent, StateLog, lanes_spent};
use rusqlite::{Connection, params};
use serde_json::json;
use store::Store;
use tracker::{BuildWait, LaneWaits, NewUnit, On, RoomWait, Tracker, WaitsOn};
use wf::{SignedDuration, Timestamp, UnitId};

const MINUTE_MS: i64 = 60_000;
const NOW: i64 = 120;

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

#[derive(Clone, Copy)]
struct Process {
    lane: &'static str,
    span: i64,
}

struct Night {
    state: tempfile::TempDir,
    store: Store,
    log: Connection,
}

impl Night {
    fn new() -> Night {
        let state = tempfile::tempdir().unwrap();
        let store = Store::open(&state.path().join(wf::DATABASE_FILE), uuid::Uuid::nil()).unwrap();
        let path = wf::log_path(state.path());
        drop(logdb::open(&path, String::from("fixture"), |error| panic!("{error}")).unwrap());
        let log = Connection::open(path).unwrap();
        Night { state, store, log }
    }

    fn unit(&mut self, title: &str, added: i64) -> UnitId {
        Tracker::new(&mut self.store)
            .add(title, "", "issue", at(added))
            .unwrap()
    }

    fn unit_held_up(&mut self, title: &str, on: On, added: i64) -> UnitId {
        let new = NewUnit {
            title,
            kind: "issue",
            needs: &[on],
            ..NewUnit::default()
        };
        Tracker::new(&mut self.store)
            .add_unit(&new, at(added))
            .unwrap()
    }

    fn claim(&mut self, lane: &str, minute: i64) -> UnitId {
        Tracker::new(&mut self.store)
            .claim(lane, SignedDuration::from_hours(9), at(minute))
            .unwrap()
            .unwrap()
            .unit
            .id
    }

    fn span(
        &self,
        process: Option<Process>,
        name: &str,
        fields: &serde_json::Value,
        from: i64,
        until: Option<i64>,
    ) -> i64 {
        self.log
            .execute(
                "INSERT INTO span (parent, invocation, name, target, fields, opened_at, closed_at)
                 VALUES (?1, COALESCE((SELECT invocation FROM span WHERE id = ?1), 'process-' || (SELECT count(*) FROM span)), ?2, 'fixture', ?3, ?4, ?5)",
                params![
                    process.map(|process| process.span),
                    name,
                    fields.to_string(),
                    at(from).as_microsecond(),
                    until.map(|until| at(until).as_microsecond())
                ],
            )
            .unwrap();
        self.log.last_insert_rowid()
    }

    fn logs(&self, process: Process, event: &str, minute: i64) {
        self.logs_with(process, event, minute, &json!({"holder": process.lane}));
    }

    fn logs_with(&self, process: Process, event: &str, minute: i64, fields: &serde_json::Value) {
        self.log
            .execute(
                "INSERT INTO event (at, level, target, name, span, invocation, fields)
                 SELECT ?1, 'INFO', 'fixture', ?2, id, invocation, ?3 FROM span WHERE id = ?4",
                params![
                    at(minute).as_microsecond(),
                    event,
                    fields.to_string(),
                    process.span
                ],
            )
            .unwrap();
    }

    fn process(&self, lane: &'static str, from: i64, until: Option<i64>) -> Process {
        let process = self.process_before_its_first_poll(lane, from, until);
        self.polls(process, from, None);
        process
    }

    fn process_before_its_first_poll(
        &self,
        lane: &'static str,
        from: i64,
        until: Option<i64>,
    ) -> Process {
        let span = self.span(None, "cmd", &json!({"command": "lane"}), from, until);
        Process { lane, span }
    }

    fn runs_scheduled(&self, process: Process, from: i64, until: Option<i64>) {
        let fields = json!({"function": "probes", "run": 1, "lane": process.lane});
        self.span(Some(process), "schedule", &fields, from, until);
    }

    fn polls(&self, process: Process, minute: i64, reason: Option<Idle>) {
        let holder = json!({"holder": process.lane});
        let span = self.span(Some(process), "lane", &holder, minute, Some(minute));
        let polled = Process { span, ..process };
        self.span(Some(polled), "take", &holder, minute, Some(minute));
        if let Some(event) = reason.and_then(Idle::event) {
            self.logs(polled, event, minute);
        }
    }

    fn runs(&self, process: Process, unit: UnitId, from: i64, until: Option<i64>) {
        let fields = json!({"unit": unit.0, "attempt": 1, "holder": process.lane});
        self.span(Some(process), "run", &fields, from, until);
    }

    fn step(&self, unit: UnitId, seq: i64, kind: &str, from: i64, until: i64) {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, ?2, ?3, '{}', ?4)",
            params![unit.0, seq, kind, at(from).as_millisecond()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = '{}', ended_at = ?2 WHERE id = ?1",
            params![sql.last_insert_rowid(), at(until).as_millisecond()],
        )
        .unwrap();
    }

    fn waits_for_room(&mut self, lane: &str, unit: UnitId, from: i64, until: i64) {
        let wait = RoomWait {
            unit,
            attempt: 1,
            memory: Some(1),
            slots: Vec::new(),
            why: String::from("no room"),
        };
        let mut waits = LaneWaits::new(&mut self.store);
        waits.waits_for_room(lane, &wait, || at(from)).unwrap();
        assert!(waits.end(lane, WaitsOn::Room, || at(until)).unwrap());
    }

    fn waits_for_build(&mut self, lane: &str, unit: UnitId, from: i64, until: i64) {
        let wait = BuildWait {
            unit,
            attempt: 1,
            why: String::from("another lane builds it"),
        };
        let mut waits = LaneWaits::new(&mut self.store);
        waits.waits_for_build(lane, &wait, || at(from)).unwrap();
        assert!(waits.end(lane, WaitsOn::Build, || at(until)).unwrap());
    }

    fn pauses(&mut self, lane: &str, from: i64, until: i64) {
        let mut waits = LaneWaits::new(&mut self.store);
        waits
            .paused_for_usage(lane, at(until), "5% is left", || at(from))
            .unwrap();
        assert!(waits.end(lane, WaitsOn::Usage, || at(until)).unwrap());
    }

    fn spent_with_alive(&self, alive: &[&str]) -> LanesSpent {
        let log = StateLog::open(self.state.path()).unwrap();
        let spent = lanes_spent(
            &log,
            self.store.sql().unwrap(),
            at(0),
            at(NOW),
            &|lane: &str| Ok(alive.contains(&lane)),
        )
        .unwrap();
        for lane in &spent.lanes {
            assert_eq!(lane.parts.sum(), NOW * MINUTE_MS, "{lane:?}");
        }
        let lanes = i64::try_from(spent.lanes.len()).unwrap();
        assert_eq!(spent.parts.sum(), lanes * NOW * MINUTE_MS);
        spent
    }

    fn spent(&self) -> LanesSpent {
        self.spent_with_alive(&[])
    }
}

fn minutes(parts: &LaneParts) -> Vec<(&'static str, i64)> {
    [
        ("working", parts.working_ms),
        ("room", parts.room_ms),
        ("build", parts.build_ms),
        ("usage", parts.usage_ms),
    ]
    .into_iter()
    .chain(parts.idle_ms.iter().map(|(idle, ms)| (idle.name(), *ms)))
    .chain([("not_running", parts.not_running_ms)])
    .filter(|(_, ms)| *ms != 0)
    .map(|(part, ms)| (part, ms / MINUTE_MS))
    .collect()
}

fn faults(spent: &LanesSpent) -> Vec<(&str, i64, Vec<&str>)> {
    spent
        .faults
        .iter()
        .map(|fault| {
            let units = fault.units.iter().map(|unit| unit.title.as_str()).collect();
            (fault.lane.as_str(), fault.idle_ms / MINUTE_MS, units)
        })
        .collect()
}

#[test]
fn only_the_hour_idle_with_no_reason_beside_a_queued_unit_is_a_fault() {
    let mut night = Night::new();
    night.unit("Greet the world", -60);
    let worked = night.claim("lane-1", 0);
    night.unit("Say goodbye", -30);
    let one = night.process("lane-1", 0, Some(NOW));
    night.runs(one, worked, 0, Some(90));
    night.waits_for_room("lane-1", worked, 20, 30);
    for minute in [90, 100, 110] {
        night.polls(one, minute, Some(Idle::Waiting));
    }
    let two = night.process("lane-2", 0, Some(NOW));
    night.pauses("lane-2", 0, 60);
    for minute in [60, 80, 100] {
        night.polls(two, minute, None);
    }
    let spent = night.spent();
    assert_eq!(
        minutes(&spent.lanes[0].parts),
        [("working", 80), ("room", 10), ("lane.waiting", 30)]
    );
    assert_eq!(
        minutes(&spent.lanes[1].parts),
        [("usage", 60), ("no_reason", 60)]
    );
    assert_eq!(faults(&spent), [("lane-2", 60, vec!["Say goodbye"])]);
    assert_eq!(
        (spent.faults[0].from, spent.faults[0].until),
        (at(60), at(NOW))
    );
    assert_eq!(
        spent.human(),
        "What each lane did from 2027-01-15T08:00:00Z to 2027-01-15T10:00:00Z

TIME                    lane-1  lane-2  TOTAL
working                 1h 20m  0s      1h 20m
waiting for room        10m     0s      10m
paused for usage        0s      1h      1h
idle, lane.waiting      30m     0s      30m
idle, no reason logged  0s      1h      1h
the period              2h      2h      4h

Faults: idle for more than 10m beside work it could take

LANE    IDLE  WHEN                                          LOGGED            QUEUED
lane-2  1h    2027-01-15T09:00:00Z to 2027-01-15T10:00:00Z  no reason logged  Say goodbye (unit 2)"
    );
    let json = serde_json::to_value(&spent).unwrap();
    assert_eq!(
        json["lanes"][1]["parts"],
        json!({"working_ms": 0, "room_ms": 0, "build_ms": 0, "usage_ms": 60 * MINUTE_MS,
               "idle_ms": {"no_reason": 60 * MINUTE_MS}, "not_running_ms": 0})
    );
    assert_eq!(json["faults"][0]["logged"], json!(["no_reason"]));
    assert_eq!(
        json["faults"][0]["units"],
        json!([{"title": "Say goodbye", "unit": 2}])
    );
}

#[test]
fn a_run_that_never_closed_ends_at_the_last_thing_its_own_process_logged() {
    let mut night = Night::new();
    let worked = night.unit("Greet the world", -60);
    night.claim("lane-1", 0);
    let killed = night.process("lane-1", 0, None);
    night.runs(killed, worked, 0, None);
    night.logs(killed, "job.launched", 30);
    let next = night.process("lane-1", 60, Some(100));
    night.polls(next, 60, Some(Idle::Waiting));
    let expected = [("working", 30), ("lane.waiting", 40), ("not_running", 50)];
    for alive in [&[][..], &["lane-1"]] {
        let spent = night.spent_with_alive(alive);
        assert_eq!(minutes(&spent.lanes[0].parts), expected, "{alive:?}");
    }
}

#[test]
fn a_log_of_whole_commands_and_one_of_cut_commands_spend_a_lanes_time_the_same() {
    let command = [
        String::from("claude"),
        "Greet the world. ".repeat(4_000),
        String::from("--model"),
    ];
    let [whole, cut] = [format!("{command:?}"), os::logged_argv(&command)].map(|argv| {
        let mut night = Night::new();
        let worked = night.unit("Greet the world", -60);
        night.claim("lane-1", 0);
        let killed = night.process("lane-1", 0, None);
        night.runs(killed, worked, 0, None);
        night.logs_with(killed, "job.launched", 29, &json!({"id": 1, "argv": argv}));
        let started = json!({"command": argv, "code": 0, "took_ms": 9});
        night.logs_with(killed, "os.run", 30, &started);
        minutes(&night.spent().lanes[0].parts)
    });
    assert_eq!(whole, [("working", 30), ("not_running", 90)]);
    assert_eq!(whole, cut);
}

#[test]
fn an_open_run_counts_to_now_only_in_the_newest_process_of_a_lane_that_is_alive() {
    let mut night = Night::new();
    let worked = night.unit("Greet the world", -60);
    night.claim("lane-1", 0);
    let killed = night.process("lane-1", 0, None);
    night.runs(killed, worked, 0, None);
    night.logs(killed, "job.launched", 20);
    let running = night.process("lane-1", 50, None);
    night.runs(running, worked, 50, None);
    night.logs(running, "job.launched", 60);
    assert_eq!(
        minutes(&night.spent_with_alive(&["lane-1"]).lanes[0].parts),
        [("working", 90), ("not_running", 30)]
    );
    assert_eq!(
        minutes(&night.spent().lanes[0].parts),
        [("working", 30), ("not_running", 90)]
    );
}

#[test]
fn a_killed_run_ends_at_its_last_event_while_the_restarted_lane_has_yet_to_poll() {
    let mut night = Night::new();
    let worked = night.unit("Greet the world", -60);
    night.claim("lane-1", 0);
    let killed = night.process("lane-1", 0, None);
    night.runs(killed, worked, 0, None);
    night.logs(killed, "job.launched", 30);
    let restarted = night.process_before_its_first_poll("lane-1", 112, None);
    night.runs_scheduled(restarted, 112, Some(115));
    night.runs_scheduled(restarted, 115, None);
    let before_its_first_poll = minutes(&night.spent_with_alive(&["lane-1"]).lanes[0].parts);
    assert_eq!(
        before_its_first_poll,
        [("working", 30), ("no_reason", 8), ("not_running", 82)]
    );
    night.polls(restarted, NOW, None);
    assert_eq!(
        minutes(&night.spent_with_alive(&["lane-1"]).lanes[0].parts),
        before_its_first_poll
    );
}

#[test]
fn a_lane_killed_while_idle_has_no_fault_past_its_last_poll_while_restarted_and_yet_to_poll() {
    let mut night = Night::new();
    night.unit("Say goodbye", -30);
    let killed = night.process("lane-1", 0, None);
    night.polls(killed, 20, None);
    let restarted = night.process_before_its_first_poll("lane-1", 112, None);
    night.runs_scheduled(restarted, 112, None);
    let spent = night.spent_with_alive(&["lane-1"]);
    assert_eq!(
        minutes(&spent.lanes[0].parts),
        [("no_reason", 28), ("not_running", 92)]
    );
    assert_eq!(faults(&spent), [("lane-1", 20, vec!["Say goodbye"])]);
    assert_eq!(spent.faults[0].until, at(20));
}

#[test]
fn a_scheduled_function_run_between_polls_or_by_hand_is_no_process_of_a_lane() {
    let mut night = Night::new();
    let worked = night.unit("Greet the world", -60);
    night.claim("lane-1", 0);
    let lane = night.process_before_its_first_poll("lane-1", 0, None);
    let holder = json!({"holder": "lane-1"});
    let span = night.span(Some(lane), "lane", &holder, 0, None);
    let polling = Process { span, ..lane };
    night.runs_scheduled(polling, 10, Some(20));
    night.runs(lane, worked, 20, None);
    let by_hand = night.span(None, "cmd", &json!({"command": "schedule"}), 30, Some(40));
    let by_hand = Process {
        lane: "lane-1",
        span: by_hand,
    };
    let fields = json!({"function": "probes", "run": 2});
    night.span(Some(by_hand), "schedule", &fields, 30, Some(40));
    let spent = night.spent_with_alive(&["lane-1"]);
    assert_eq!(spent.lanes.len(), 1);
    assert_eq!(
        minutes(&spent.lanes[0].parts),
        [("working", 100), ("no_reason", 20)]
    );
}

#[test]
fn an_idle_lane_that_was_killed_ran_until_its_last_poll_though_a_poll_logs_no_event() {
    let mut night = Night::new();
    night.unit("Say goodbye", -30);
    let killed = night.process("lane-1", 0, None);
    for minute in [20, 40] {
        night.polls(killed, minute, None);
    }
    let spent = night.spent();
    assert_eq!(
        minutes(&spent.lanes[0].parts),
        [("no_reason", 40), ("not_running", 80)]
    );
    assert_eq!(faults(&spent), [("lane-1", 40, vec!["Say goodbye"])]);
}

#[test]
fn a_reason_holds_until_the_next_poll_and_every_other_reason_excuses_the_lane() {
    for idle in [
        Idle::Waiting,
        Idle::Blocked,
        Idle::BlockedOnOwner,
        Idle::LeftRunning,
        Idle::QueueFull,
        Idle::EveryListedIssueHeldElsewhere,
        Idle::TakeFailed,
        Idle::TakeWaitsOutGithub,
        Idle::WaitsOutAnOutage,
        Idle::FinishesWaits,
        Idle::StopsClaiming,
        Idle::ClaimsHeld,
        Idle::RunMoves,
        Idle::NothingFits,
        Idle::OnlyOtherLabels,
    ] {
        let mut night = Night::new();
        night.unit("Say goodbye", -30);
        let lane = night.process("lane-1", 0, Some(NOW));
        night.polls(lane, 1, Some(idle));
        night.polls(lane, 31, Some(idle));
        night.polls(lane, 61, None);
        let spent = night.spent();
        assert_eq!(
            minutes(&spent.lanes[0].parts),
            [(idle.name(), 60), ("no_reason", 60)],
        );
        let is_a_fault = matches!(idle, Idle::NothingFits | Idle::OnlyOtherLabels);
        let (idled, logged) = if is_a_fault {
            (120, vec![idle, Idle::NoReason])
        } else {
            (59, vec![Idle::NoReason])
        };
        assert_eq!(faults(&spent), [("lane-1", idled, vec!["Say goodbye"])]);
        assert_eq!(
            spent.faults[0].logged.iter().copied().collect::<Vec<_>>(),
            logged
        );
    }
}

#[test]
fn a_reason_logged_once_holds_through_silent_polls_until_the_lane_logs_that_it_is_over() {
    let held = "lane.every_listed_issue_held_elsewhere";
    for (over, after) in [
        ("lane.nothing_to_take", "no_reason"),
        ("lane.idle_ended", "no_reason"),
        ("lane.queue_full", "lane.queue_full"),
        ("lane.claims_held", "lane.claims_held"),
    ] {
        let mut night = Night::new();
        night.unit("Say goodbye", -30);
        let lane = night.process("lane-1", 0, Some(NOW));
        let holder = json!({"holder": "lane-1"});
        let idle = json!({"holder": "lane-1", "idle_ms": 0});
        night.logs_with(lane, held, 0, &idle);
        for minute in [20, 40, 60] {
            night.polls(lane, minute, None);
        }
        let logs_at_each_look = over == "lane.claims_held";
        let fields = if logs_at_each_look { &holder } else { &idle };
        night.logs_with(lane, over, 60, fields);
        let spent = night.spent();
        assert_eq!(
            minutes(&spent.lanes[0].parts)
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            [(held, 60), (after, 60)].into(),
            "{over}"
        );
        assert_eq!(spent.faults.len(), usize::from(after == "no_reason"));
    }
}

#[test]
fn a_reason_still_held_ends_with_the_process_that_logged_it() {
    let night = Night::new();
    let killed = night.process("lane-1", 0, Some(30));
    let idle = json!({"holder": "lane-1", "idle_ms": 0});
    night.logs_with(killed, "lane.queue_full", 0, &idle);
    night.polls(killed, 20, None);
    let next = night.process("lane-1", 30, Some(NOW));
    night.polls(next, 60, None);
    assert_eq!(
        minutes(&night.spent().lanes[0].parts),
        [("lane.queue_full", 30), ("no_reason", 90)]
    );
}

#[test]
fn a_poll_inside_one_lane_span_ends_the_reason_before_it() {
    let night = Night::new();
    let process = night.process("lane-1", 0, Some(NOW));
    let holder = json!({"holder": "lane-1"});
    let span = night.span(Some(process), "lane", &holder, 0, Some(NOW));
    let forever = Process { span, ..process };
    for (minute, reason) in [
        (0, Some(Idle::Blocked)),
        (40, None),
        (70, Some(Idle::Waiting)),
    ] {
        night.span(Some(forever), "take", &holder, minute, Some(minute));
        if let Some(event) = reason.and_then(Idle::event) {
            night.logs(forever, event, minute);
        }
    }
    assert_eq!(
        minutes(&night.spent().lanes[0].parts),
        [
            ("lane.waiting", 50),
            ("lane.blocked", 40),
            ("no_reason", 30)
        ]
    );
}

#[test]
fn a_fault_is_longer_than_the_floor_and_names_only_units_queued_throughout_it() {
    let mut night = Night::new();
    let lane = night.process("lane-1", 0, Some(NOW));
    let gone = night.unit("Queued for ten minutes", 0);
    assert_eq!(night.claim("lane-9", 10), gone);
    assert_eq!(faults(&night.spent()), []);
    night.unit("Queued late", 100);
    night.unit("Queued at the half", 60);
    assert_eq!(
        faults(&night.spent()),
        [("lane-1", 60, vec!["Queued at the half"])]
    );
    night.polls(lane, 105, Some(Idle::Waiting));
    assert_eq!(
        faults(&night.spent()),
        [("lane-1", 45, vec!["Queued at the half"])]
    );
}

#[test]
fn stretches_beside_units_that_followed_each_other_are_faults_of_their_own() {
    let mut night = Night::new();
    night.process("lane-1", 0, Some(NOW));
    let first = night.unit("First", 0);
    night.unit("Second", 40);
    assert_eq!(night.claim("lane-9", 60), first);
    assert_eq!(
        faults(&night.spent()),
        [
            ("lane-1", 60, vec!["First"]),
            ("lane-1", 80, vec!["Second"])
        ]
    );
}

#[test]
fn a_queued_unit_is_no_work_to_take_until_its_needs_are_met() {
    let mut night = Night::new();
    night.process("lane-1", 0, Some(NOW));
    let needed = night.unit("Lay the pipe", -30);
    assert_eq!(night.claim("lane-9", -20), needed);
    night.unit_held_up("Turn on the water", On::Unit(needed), -10);
    assert_eq!(faults(&night.spent()), []);
    Tracker::new(&mut night.store)
        .finish(needed, 1, "landed", at(50))
        .unwrap();
    assert_eq!(
        faults(&night.spent()),
        [("lane-1", 70, vec!["Turn on the water"])]
    );
}

#[test]
fn a_pause_for_usage_is_never_a_fault_and_ends_the_stretch_it_interrupts() {
    let mut night = Night::new();
    night.unit("Say goodbye", -30);
    night.process("lane-1", 0, Some(NOW));
    night.pauses("lane-1", 5, 110);
    let spent = night.spent();
    assert_eq!(
        minutes(&spent.lanes[0].parts),
        [("usage", 105), ("no_reason", 15)]
    );
    assert_eq!(faults(&spent), []);
}

#[test]
fn in_a_run_a_pause_counts_only_where_it_kept_a_session_from_starting() {
    let mut night = Night::new();
    let worked = night.unit("Greet the world", -60);
    night.claim("lane-1", 0);
    let lane = night.process("lane-1", 0, Some(NOW));
    night.runs(lane, worked, 0, Some(NOW));
    night.step(worked, 1, CHECK_STEP, 0, 30);
    night.step(worked, 2, SESSION_STEP, 30, NOW);
    night.pauses("lane-1", 10, 50);
    night.waits_for_build("lane-1", worked, 60, 75);
    assert_eq!(
        minutes(&night.spent().lanes[0].parts),
        [("working", 85), ("build", 15), ("usage", 20)]
    );
}

#[test]
fn a_period_with_no_lane_or_from_before_the_log_says_so() {
    let night = Night::new();
    assert_eq!(
        night.spent().human(),
        "No lane ran from 2027-01-15T08:00:00Z to 2027-01-15T10:00:00Z"
    );
    let lane = night.process("lane-1", 30, Some(NOW));
    night.polls(lane, 30, Some(Idle::Waiting));
    let spent = night.spent();
    assert_eq!(spent.log_begins, Some(at(30)));
    let human = spent.human();
    for said in [
        "The log begins at 2027-01-15T08:30:00Z, so the time before it counts as not running.",
        "No lane sat idle for more than 10m beside work it could take.",
    ] {
        assert!(human.contains(said), "{human}");
    }
}
