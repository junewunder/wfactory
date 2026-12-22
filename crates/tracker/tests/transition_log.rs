#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};
use tracker::{Claim, Every, NewUnit, On, Probe, Probes, Schedule, Tracker, Wait};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_secs(60);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

fn claimed(outcome: Result<Claim, Wait>) -> Claim {
    match outcome {
        Ok(claim) => claim,
        Err(wait) => panic!("expected a claim, got {wait}"),
    }
}

type Fields = BTreeMap<String, String>;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<(String, Fields)>>>);

struct FieldVisitor<'a>(&'a mut Fields);

impl Visit for FieldVisitor<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }
}

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let mut fields = Fields::new();
        event.record(&mut FieldVisitor(&mut fields));
        self.0
            .lock()
            .unwrap()
            .push((event.metadata().name().to_owned(), fields));
    }
}

#[test]
fn every_transition_logs_exactly_one_transition_event_with_its_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let capture = Capture::default();
    let subscriber = Registry::default().with(capture.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut store = Store::open(&path, Uuid::from_u128(1)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        let id = tracker.add("logged", "", "unit", at(0)).unwrap();
        let claim = claimed(tracker.claim("lane", TTL, at(1)).unwrap());
        tracker.renew(id, claim.attempt, TTL, at(2)).unwrap();
        tracker.finish(id, claim.attempt, "shipped", at(3)).unwrap();
        assert!(tracker.requeue(id, "", at(4)).is_err());
    });
    let events = capture.0.lock().unwrap();
    let transitions: Vec<&Fields> = events
        .iter()
        .filter(|(name, _)| name == "transition")
        .map(|(_, fields)| fields)
        .collect();
    let rows: i64 = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT count(*) FROM transition", [], |row| row.get(0))
        .unwrap();
    assert_eq!(i64::try_from(transitions.len()).unwrap(), rows);
    let expected = [
        ("queued", "claim", "claimed", "lane", ""),
        ("claimed", "renew", "claimed", "lane", ""),
        ("claimed", "finish", "done", "lane", "shipped"),
    ];
    assert_eq!(transitions.len(), expected.len());
    for (fields, (from, event, to, actor, note)) in transitions.iter().zip(expected) {
        assert_eq!(fields["machine"], "unit");
        assert_eq!(fields["id"], "1");
        assert_eq!(fields["from"], from);
        assert_eq!(fields["event"], event);
        assert_eq!(fields["to"], to);
        assert_eq!(fields["detail"], r#"{"attempt":1}"#);
        assert_eq!(fields["actor"], actor);
        assert_eq!(fields["note"], note);
    }
}

#[test]
fn a_schedule_and_a_probe_due_because_they_are_dated_ahead_are_each_logged_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let capture = Capture::default();
    let subscriber = Registry::default().with(capture.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut store = Store::open(&path, Uuid::from_u128(1)).unwrap();
        let every = Every {
            name: "file-unwritten",
            interval: TTL,
        };
        let on = On::Probe {
            name: String::from("released"),
            arg: String::from("v2"),
        };
        Tracker::new(&mut store)
            .add_unit(
                &NewUnit {
                    title: "ship it",
                    kind: "unit",
                    needs: &[on],
                    ..NewUnit::default()
                },
                at(0),
            )
            .unwrap();
        let probes = [Probe::new("released", TTL, |_: &str| Ok(None::<String>))];
        for now in [at(3600), at(0), at(60)] {
            let taken = Schedule::new(&mut store)
                .take_due(&[every], "lane", now)
                .unwrap()
                .unwrap();
            Schedule::new(&mut store).end(&taken, None, now).unwrap();
            assert_eq!(
                Probes::new(&mut store)
                    .run_due(&probes, &|| now)
                    .unwrap()
                    .len(),
                1
            );
        }
    });
    let events = capture.0.lock().unwrap();
    for name in ["schedule.dated_ahead", "probe.dated_ahead"] {
        let logged: Vec<&Fields> = events
            .iter()
            .filter(|(found, _)| found == name)
            .map(|(_, fields)| fields)
            .collect();
        assert_eq!(logged.len(), 1, "{name}: {events:?}");
        assert_eq!(logged[0]["dated"], at(3600).to_string());
        assert_eq!(logged[0]["now"], at(0).to_string());
    }
}

#[test]
fn a_transition_that_is_rolled_back_is_never_logged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let capture = Capture::default();
    let subscriber = Registry::default().with(capture.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut store = Store::open(&path, Uuid::from_u128(1)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        tracker.add("lapses cleanly", "", "unit", at(0)).unwrap();
        tracker.add("lapses corrupt", "", "unit", at(0)).unwrap();
        claimed(tracker.claim("first", TTL, at(1)).unwrap());
        claimed(tracker.claim("second", TTL, at(1)).unwrap());
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute("UPDATE unit SET attempt = -1 WHERE id = 2", [])
            .unwrap();
        capture.0.lock().unwrap().clear();
        assert!(tracker.expire(at(1000), &|_| true).is_err());
    });
    let state: String = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT state FROM unit WHERE id = 1", [], |row| row.get(0))
        .unwrap();
    assert_eq!(state, "claimed");
    let events = capture.0.lock().unwrap();
    assert!(
        events.iter().all(|(name, _)| name != "transition"),
        "{events:?}"
    );
}
