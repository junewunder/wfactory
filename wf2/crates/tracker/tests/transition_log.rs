#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};
use tracker::{Claim, Tracker, Wait};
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
        let id = tracker.add("logged", "", "task", at(0)).unwrap();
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
        assert_eq!(fields["machine"], "task");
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
fn a_transition_that_is_rolled_back_is_never_logged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let capture = Capture::default();
    let subscriber = Registry::default().with(capture.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut store = Store::open(&path, Uuid::from_u128(1)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        tracker.add("lapses cleanly", "", "task", at(0)).unwrap();
        tracker.add("lapses corrupt", "", "task", at(0)).unwrap();
        claimed(tracker.claim("first", TTL, at(1)).unwrap());
        claimed(tracker.claim("second", TTL, at(1)).unwrap());
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute("UPDATE task SET attempt = -1 WHERE id = 2", [])
            .unwrap();
        capture.0.lock().unwrap().clear();
        assert!(tracker.claim("third", TTL, at(1000)).is_err());
    });
    let state: String = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT state FROM task WHERE id = 1", [], |row| row.get(0))
        .unwrap();
    assert_eq!(state, "claimed");
    let events = capture.0.lock().unwrap();
    assert!(
        events.iter().all(|(name, _)| name != "transition"),
        "{events:?}"
    );
}
