use jiff::tz::TimeZone;
use store::Store;
use tracker::{FiledAs, On, Outside, Tracker, UnitId, WaitInput};

use super::{Db, NO_SCOPES, TTL, at, listed_issues};
use crate::output::Render;
use crate::status::{Page, QueueSeen, Shows, Status, queue, status};

const SESSION: &str = "asked-here";
const LANE_NEXT: &str = "a lane resumes it next";

fn claimed_wish(store: &mut Store) -> tracker::Claim {
    let filed = FiledAs {
        key: lane::issue_key("o/r", 7),
        shown: String::from("fold (#7)"),
    };
    let listed = [Outside {
        labels: vec![String::from("wf")],
        ..Outside::new(filed.key.as_str(), "fold", "issue")
    }];
    let mut tracker = Tracker::new(store);
    tracker
        .begin_to_file_a_wish(SESSION, "digest", at(1))
        .unwrap();
    tracker
        .wish_is_filed(SESSION, "digest", &filed, at(1))
        .unwrap();
    tracker
        .claim_outside(SESSION, TTL, at(2), &listed)
        .unwrap()
        .unwrap()
}

fn given_back(store: &mut Store) -> UnitId {
    let claim = claimed_wish(store);
    Tracker::new(store)
        .let_go(claim.unit.id, claim.attempt, "handed back", at(3))
        .unwrap();
    claim.unit.id
}

fn waits_until(store: &mut Store, second: i64) -> UnitId {
    let claim = claimed_wish(store);
    let input = serde_json::to_string(&WaitInput {
        on: vec![On::Time(at(second))],
        wake_on_stalled: false,
        give_up_after: None,
    })
    .unwrap();
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 0, 'wait', ?3, ?4)",
            (claim.unit.id.0, claim.attempt, input, at(3).as_millisecond()),
        )
        .unwrap();
    Tracker::new(store)
        .suspend(claim.unit.id, claim.attempt, "waits", at(3))
        .unwrap();
    claim.unit.id
}

fn shown(store: &mut Store, second: i64) -> Status {
    let os = test_services::Scripted::new();
    status(store, &os, at(second), None, &NO_SCOPES, None).unwrap()
}

fn page(shown: &Status, store: &mut Store) -> String {
    Page::of("toy", shown, store, Shows::Everything, TimeZone::UTC)
        .unwrap()
        .html()
}

#[test]
fn a_kept_unit_whose_wait_is_over_waits_for_its_session_and_is_promised_to_no_lane() {
    let db = Db::new();
    let mut store = db.store();
    let unit = waits_until(&mut store, 10);
    let kept = crate::wish::kept_after_its_wait(unit, SESSION);
    for (second, is_over) in [(9, false), (11, true)] {
        let shown = shown(&mut store, second);
        let text = shown.human();
        assert_eq!(text.contains(&kept), is_over, "{text}");
        assert!(!text.contains(LANE_NEXT), "{text}");
        let html = page(&shown, &mut store);
        let (_, waits) = html.split_once("<section id=\"waits\">").unwrap();
        let (waits, _) = waits.split_once("</section>").unwrap();
        assert_eq!(waits.contains(SESSION), is_over, "{waits}");
        assert!(!html.contains(LANE_NEXT), "{html}");
    }
}

#[test]
fn a_kept_unit_given_back_is_neither_takeable_nor_stale_until_its_issue_is_listed() {
    let db = Db::new();
    let mut store = db.store();
    let unit = given_back(&mut store);
    let kept = crate::wish::kept_in_the_queue(unit, SESSION);
    for (name, listed) in [
        ("GitHub was not listed", vec![]),
        (
            "listed before the unit was made",
            vec![listed_issues(&[], 1)],
        ),
        (
            "listed since, without its label",
            vec![listed_issues(&[], 8)],
        ),
    ] {
        let seen = QueueSeen {
            listed,
            ..QueueSeen::default()
        };
        let queue = queue(&mut store, at(9), &seen).unwrap();
        let units: Vec<UnitId> = queue
            .kept_for_sessions
            .iter()
            .map(|line| line.unit)
            .collect();
        assert_eq!(units, [unit], "{name}");
        assert_eq!(queue.queued.kept_for_sessions, 1, "{name}");
        assert_eq!((queue.takeable.len(), queue.stale.len()), (0, 0), "{name}");
        assert!(queue.next.is_empty(), "{name}");
        assert_eq!(
            queue.idle_because(&tracker::LabelFilter::default()),
            "nothing to take: 1 kept for the session that asked",
            "{name}"
        );
        let mut text = String::new();
        queue.human(&mut text);
        assert!(text.starts_with("queued: 1 unit: 0 takeable now"), "{text}");
        assert!(text.contains(&kept), "{text}");
        assert!(!text.contains("tracker drop"), "{text}");
        let mut shown = shown(&mut store, 9);
        shown.with_queue(queue);
        let html = page(&shown, &mut store);
        assert!(
            html.contains("Kept for the session that asked for it: 1"),
            "{html}"
        );
    }
    let approved = QueueSeen {
        listed: vec![listed_issues(&[7], 8)],
        ..QueueSeen::default()
    };
    let queue = queue(&mut store, at(9), &approved).unwrap();
    assert_eq!(
        (queue.takeable.len(), queue.kept_for_sessions.len()),
        (1, 0)
    );
}
