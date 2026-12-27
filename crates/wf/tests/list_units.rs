#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use store::Store;
use test_services::command_in_world;
use tracker::{NewUnit, On, Tracker, UnitId};

const HOUR: SignedDuration = SignedDuration::from_hours(1);

struct Units {
    state: tempfile::TempDir,
    store: Store,
    now: Timestamp,
}

impl Units {
    fn new() -> Units {
        let state = tempfile::tempdir().unwrap();
        let store = Store::open(&state.path().join("state.db"), uuid::Uuid::now_v7()).unwrap();
        Units {
            state,
            store,
            now: Timestamp::from_second(1_800_000_000).unwrap(),
        }
    }

    fn tracker(&mut self) -> Tracker<'_> {
        Tracker::new(&mut self.store)
    }

    fn add(&mut self, title: &str, priority: i64, needs: &[On]) -> UnitId {
        let unit = NewUnit {
            title,
            kind: "unit",
            priority,
            needs,
            ..NewUnit::default()
        };
        let now = self.now;
        self.tracker().add_unit(&unit, now).unwrap()
    }

    fn claim(&mut self, holder: &str) -> UnitId {
        let now = self.now;
        let claimed = self.tracker().claim(holder, HOUR, now).unwrap();
        claimed.unwrap().unit.id
    }

    fn finish(&mut self, id: UnitId, at: Timestamp) {
        self.tracker().finish(id, 1, "done", at).unwrap();
    }

    fn done(&mut self, how_many: usize, at: Timestamp) {
        for _ in 0..how_many {
            self.add("fold a map", 100, &[]);
            let id = self.claim("lane");
            self.finish(id, at);
        }
    }

    fn dropped(&mut self, at: Timestamp) {
        let id = self.add("moot", 0, &[]);
        self.tracker().drop_unit(id, "moot", at).unwrap();
    }

    fn stuck(&mut self) -> UnitId {
        self.add("no api", 100, &[]);
        let id = self.claim("lane");
        let now = self.now;
        self.tracker().escalate(id, 1, "no api", now).unwrap();
        id
    }

    fn parked(&mut self) -> UnitId {
        let id = self.add("later", 0, &[]);
        let now = self.now;
        self.tracker().park(id, "later", now).unwrap();
        id
    }

    fn says(&self, args: &[&str]) -> String {
        list(self.state.path(), args)
    }

    fn json(&self, args: &[&str]) -> Vec<i64> {
        let units: Value = serde_json::from_str(&self.says(&[&["--json"], args].concat())).unwrap();
        let units = units.as_array().unwrap().iter();
        units.map(|unit| unit["id"].as_i64().unwrap()).collect()
    }
}

fn list(state: &Path, args: &[&str]) -> String {
    tracker(state, "list", args)
}

fn tracker(state: &Path, command: &str, args: &[&str]) -> String {
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state)
        .args(["tracker", command])
        .args(args)
        .env("WF_STATE_DIR", state)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn ids(human: &str) -> Vec<i64> {
    human
        .lines()
        .filter_map(|line| line.split(' ').next()?.parse().ok())
        .collect()
}

fn numbers(units: &[UnitId]) -> Vec<i64> {
    units.iter().map(|unit| unit.0).collect()
}

#[test]
fn the_open_units_are_listed_by_what_happens_next_and_the_ended_ones_only_counted() {
    let mut units = Units::new();
    let now = units.now;
    let parked = units.parked();
    let queued = units.add("queued", 0, &[]);
    units.done(300, now);
    units.dropped(now);
    let stuck = units.stuck();
    units.add("at work", 100, &[]);
    let claimed = units.claim("lane");

    let listed = units.says(&[]);
    let expected = numbers(&[claimed, stuck, queued, parked]);
    assert_eq!(ids(&listed), expected, "{listed}");
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(
        lines.last(),
        Some(&"not shown: 300 done, 1 dropped (--all shows them)")
    );
    assert_eq!(lines.len(), 6, "a header, four rows and the counts");

    let set_aside = units.says(&["--state", "stuck", "--state", "parked"]);
    assert_eq!(ids(&set_aside), numbers(&[stuck, parked]), "{set_aside}");
    assert!(!set_aside.contains("not shown"), "{set_aside}");

    let in_queue_order = numbers(
        &units
            .tracker()
            .list(None)
            .unwrap()
            .iter()
            .map(|unit| unit.id)
            .collect::<Vec<_>>(),
    );
    assert_eq!(in_queue_order.len(), 305);
    assert_eq!(units.json(&[]), in_queue_order);
    let all = units.says(&["--all"]);
    assert_eq!(ids(&all), in_queue_order);
    assert!(!all.contains("not shown"), "{all}");
}

#[test]
fn a_pull_request_waits_on_the_requested_reviewer_even_when_a_person_merges_it() {
    let mut units = Units::new();
    let now = units.now;
    units.add("Change parser", 1, &[]);
    let unit = units.claim("lane");
    let input = serde_json::json!({
        "on": [{"probe": {"name": lane::OWNER_PR_PROBE, "arg": "7@abc/t1.a1"}}],
        "wake_on_stalled": false,
    });
    units.store.sql().unwrap().execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 0, 'wait', ?2, ?3)",
        rusqlite::params![unit.0, input.to_string(), now.as_millisecond()],
    ).unwrap();
    units.tracker().suspend(unit, 1, "waits", now).unwrap();
    let probe = tracker::Probe::new(lane::OWNER_PR_PROBE, HOUR, |_| {
        Ok(tracker::Probing::WaitsFor {
            action: tracker::RequestedAction::Review,
            why: String::from("pull request #7 needs a review by reviewer"),
            people: vec![String::from("reviewer")],
            you: false,
        })
    });
    tracker::Probes::new(&mut units.store)
        .run_due(&[probe], &|| now)
        .unwrap();
    let words = units.says(&[]);
    assert!(
        words.contains("waits on others") && words.contains("reviewer"),
        "{words}"
    );
    let json: Value = serde_json::from_str(&units.says(&["--json"])).unwrap();
    let wait = &json[0]["waiting"];
    assert_eq!(wait["people"], serde_json::json!(["reviewer"]));
    assert_eq!(wait["only_the_owner_moves"], false);
}

#[test]
fn show_keeps_a_stuck_child_apart_from_a_question_asked_of_a_colleague() {
    let mut units = Units::new();
    let now = units.now;
    let child = units.stuck();
    let question = units
        .tracker()
        .add_question(
            &tracker::NewQuestion {
                title: "Which grammar?",
                ..tracker::NewQuestion::default()
            },
            now,
        )
        .unwrap();
    tracker::record_question_recipient(&mut units.store, question.id, "ada", "operator", now)
        .unwrap();
    units.add("Change parser", 1, &[]);
    let unit = units.claim("lane");
    let input = serde_json::to_string(&tracker::WaitInput {
        on: vec![On::Unit(child), On::Question(question.reference())],
        wake_on_stalled: false,
        give_up_after: None,
    })
    .unwrap();
    units.store.sql().unwrap().execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 0, 'wait', ?2, ?3)",
        rusqlite::params![unit.0, input, now.as_millisecond()],
    ).unwrap();
    units.tracker().suspend(unit, 1, "waits", now).unwrap();
    let shown = tracker(units.state.path(), "show", &[&unit.to_string()]);
    let yours = shown
        .lines()
        .find(|line| line.starts_with("waits on you:"))
        .unwrap();
    assert!(
        yours.contains("is stuck") && !yours.contains("ada"),
        "{shown}"
    );
    assert!(shown.contains("waits on others: ada"), "{shown}");
    let listed = units.says(&[]);
    assert!(
        listed.contains("waits on you:") && listed.contains("waits on others (ada)"),
        "{listed}"
    );

    units.add("Publish", 1, &[On::Question(question.reference())]);
    let listed = units.says(&["--state", "queued"]);
    assert!(
        listed.contains("waits on others (ada) to answer") && listed.contains("Which grammar?"),
        "{listed}"
    );
}

#[test]
fn queued_units_are_listed_in_the_order_two_lanes_then_claim_them() {
    let mut units = Units::new();
    let first = units.add("first added", 0, &[]);
    let last = units.add("last", 9, &[On::Unit(first)]);
    let before_last = units.add("needed by nothing", -1, &[]);
    let urgent = units.add("urgent", 5, &[]);
    let after_last = units.add("needs the last", 10, &[On::Unit(last)]);

    let listed = ids(&units.says(&[]));
    let mut claimed = Vec::new();
    for holder in ["one", "two", "one"] {
        claimed.push(units.claim(holder));
    }
    assert_eq!(claimed, [urgent, first, before_last]);
    let now = units.now;
    units.finish(first, now);
    claimed.push(units.claim("two"));
    units.finish(last, now);
    claimed.push(units.claim("two"));
    assert_eq!(claimed.last(), Some(&after_last));
    assert_eq!(listed, numbers(&claimed));
}

#[test]
fn a_store_with_only_ended_units_says_so_and_since_lists_those_that_ended_late() {
    let mut units = Units::new();
    assert_eq!(units.says(&[]), "no open units\n");
    let now = units.now;
    units.done(2, now - HOUR * 5);
    units.dropped(now - HOUR);
    assert_eq!(
        units.says(&[]),
        "no open units; not shown: 2 done, 1 dropped (--all shows them)\n"
    );
    let open = units.add("still open", 0, &[]);

    let two_hours_ago = &(now - HOUR * 2).to_string();
    let six_hours_ago = &(now - HOUR * 6).to_string();
    let recent = units.says(&["--since", two_hours_ago]);
    assert_eq!(ids(&recent), [open.0, 3], "{recent}");
    assert!(
        recent.ends_with("not shown: 2 done (--all without --since shows them)\n"),
        "{recent}"
    );
    assert_eq!(units.json(&["--since", two_hours_ago]), [3, open.0]);
    let done_late = units.json(&["--state", "done", "--since", two_hours_ago]);
    assert!(done_late.is_empty(), "{done_late:?}");
    assert_eq!(
        units.json(&["--state", "done", "--since", six_hours_ago]),
        [1, 2]
    );
}

#[test]
fn kind_limits_the_rows_and_the_counts() {
    let mut units = Units::new();
    let now = units.now;
    units.done(2, now);
    units.add("a unit", 0, &[]);
    let review = units.tracker().add("look", "", "review", now).unwrap();

    let listed = units.says(&["--kind", "review"]);
    assert_eq!(ids(&listed), [review.0], "{listed}");
    assert!(!listed.contains("not shown"), "{listed}");
    let both = units.says(&["--kind", "review", "--kind", "unit"]);
    assert!(both.contains("not shown: 2 done"), "{both}");
    assert_eq!(units.json(&["--kind", "review"]), [review.0]);
}

#[test]
fn a_unit_kept_for_the_session_that_asked_is_promised_to_no_lane() {
    for waits in [false, true] {
        let mut units = Units::new();
        let now = units.now;
        let filed = tracker::FiledAs {
            key: String::from("wish-1"),
            shown: String::from("wish 1"),
        };
        let mut tracker = units.tracker();
        tracker
            .begin_to_file_a_wish("asked-here", "digest", now)
            .unwrap();
        tracker
            .wish_is_filed("asked-here", "digest", &filed, now)
            .unwrap();
        let listed = [tracker::Outside::new("wish-1", "fold", "unit")];
        let claim = tracker
            .claim_outside("asked-here", HOUR, now, &listed)
            .unwrap()
            .unwrap();
        let id = claim.unit.id;
        if waits {
            let input = serde_json::to_string(&tracker::WaitInput {
                on: vec![On::Time(Timestamp::UNIX_EPOCH)],
                wake_on_stalled: false,
                give_up_after: None,
            })
            .unwrap();
            let effect = "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 0, 'wait', ?2, ?3)";
            let sql = units.store.sql().unwrap();
            sql.execute(effect, (id.0, input, now.as_millisecond()))
                .unwrap();
            units.tracker().suspend(id, 1, "waits", now).unwrap();
        } else {
            units.tracker().let_go(id, 1, "handed back", now).unwrap();
        }
        let number = id.to_string();
        for (command, args) in [("list", vec![]), ("show", vec![number.as_str()])] {
            let says = self::tracker(units.state.path(), command, &args);
            assert!(says.contains("for the session asked-here"), "{says}");
            assert!(!says.contains("a lane resumes it next"), "{says}");
            assert_eq!(
                says.contains("wait over") || says.contains("wait is over"),
                waits,
                "{says}"
            );
        }
        if !waits {
            let when = self::tracker(units.state.path(), "when", &[&number]);
            assert!(
                when.contains("it waits on the session asked-here"),
                "{when}"
            );
        }
    }
}
