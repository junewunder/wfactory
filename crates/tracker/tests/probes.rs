#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicU32, Ordering};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{NewUnit, On, Probe, ProbeFn, Probed, Probes, Probing, Tracker, UnitId, Wait};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_secs(60);
const EVERY: SignedDuration = SignedDuration::from_mins(5);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Db {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

impl Db {
    fn new() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        Db { _dir: dir, path }
    }

    fn store(&self) -> Store {
        Store::open(&self.path, Uuid::from_u128(1)).unwrap()
    }
}

fn add(db: &Db, title: &str, needs: &[On]) -> UnitId {
    Tracker::new(&mut db.store())
        .add_unit(
            &NewUnit {
                title,
                kind: "unit",
                needs,
                ..NewUnit::default()
            },
            at(0),
        )
        .unwrap()
}

fn claim(db: &Db, now: Timestamp) -> Result<UnitId, Wait> {
    Tracker::new(&mut db.store())
        .claim("lane", TTL, now)
        .unwrap()
        .map(|claim| claim.unit.id)
}

fn probe(name: &str, arg: &str) -> On {
    On::Probe {
        name: name.to_owned(),
        arg: arg.to_owned(),
    }
}

fn registered(name: &str, check: ProbeFn) -> Vec<Probe> {
    vec![Probe::new(name, EVERY, check)]
}

fn run_at(db: &Db, probes: &[Probe], now: Timestamp) -> Vec<tracker::ProbeRan> {
    Probes::new(&mut db.store())
        .run_due(probes, &|| now)
        .unwrap()
}

static PUBLISHED_ASKED: AtomicU32 = AtomicU32::new(0);

fn published_on_the_second_look(arg: &str) -> Result<Option<String>, String> {
    assert_eq!(arg, "foo@2.0");
    match PUBLISHED_ASKED.fetch_add(1, Ordering::SeqCst) {
        0 => Ok(None),
        _ => Ok(Some(String::from("foo 2.0.1 is published"))),
    }
}

#[test]
fn a_unit_needing_a_probe_is_skipped_until_the_probe_says_met_then_claimed_and_the_probe_is_not_run_again()
 {
    let db = Db::new();
    let probes = registered("crate-published", published_on_the_second_look);
    let blocked = add(&db, "use foo 2", &[probe("crate-published", "foo@2.0")]);
    let free = add(&db, "tidy the readme", &[]);
    assert_eq!(
        claim(&db, at(1)),
        Ok(free),
        "the unit needing the probe is skipped"
    );
    assert!(
        matches!(claim(&db, at(1)), Err(Wait::Blocked { in_flight: 2, .. })),
        "the claimed unit and the unit waiting on a probe can both still move without the owner, so lanes keep polling"
    );
    let first = run_at(&db, &probes, at(2));
    assert_eq!(first.len(), 1);
    assert!(
        matches!(first[0].probed, Probed::NotYet { .. }),
        "{first:?}"
    );
    assert!(claim(&db, at(3)).is_err());
    assert!(
        run_at(&db, &probes, at(3)).is_empty(),
        "a probe checked less than its interval ago is not run"
    );
    let second = run_at(&db, &probes, at(2) + EVERY);
    assert!(
        matches!(&second[0].probed, Probed::Met { detail, .. } if detail == "foo 2.0.1 is published"),
        "{second:?}"
    );
    assert_eq!(claim(&db, at(2) + EVERY), Ok(blocked));
    let needs = Tracker::new(&mut db.store())
        .needs(blocked, at(2) + EVERY)
        .unwrap();
    assert!(needs[0].met);
    assert_eq!(
        needs[0].on.to_string(),
        format!(
            "probe:crate-published:foo@2.0 (met at {}: foo 2.0.1 is published)",
            at(2) + EVERY
        )
    );
    let later = add(
        &db,
        "use foo 2 again",
        &[probe("crate-published", "foo@2.0")],
    );
    assert!(
        run_at(&db, &probes, at(2) + EVERY * 10).is_empty(),
        "a met probe stays met and is never run again"
    );
    assert_eq!(PUBLISHED_ASKED.load(Ordering::SeqCst), 2);
    assert_eq!(claim(&db, at(2) + EVERY * 10), Ok(later));
}

fn unreachable(_: &str) -> Result<Option<String>, String> {
    Err(String::from("the registry is unreachable"))
}

#[test]
fn a_probe_that_errors_leaves_the_need_unmet_with_its_error_and_is_asked_again_after_its_interval()
{
    let db = Db::new();
    let probes = registered("crate-published", unreachable);
    let blocked = add(&db, "use foo 2", &[probe("crate-published", "foo@2.0")]);
    let ran = run_at(&db, &probes, at(1));
    assert_eq!(
        ran[0].probed,
        Probed::CouldNotTell {
            checked_at: at(1),
            error: String::from("the registry is unreachable"),
        }
    );
    assert!(claim(&db, at(2)).is_err(), "an error is never met");
    let needs = Tracker::new(&mut db.store()).needs(blocked, at(2)).unwrap();
    assert!(!needs[0].met);
    assert_eq!(
        needs[0].on.to_string(),
        format!(
            "probe:crate-published:foo@2.0 (could not tell when checked at {}: the registry is unreachable)",
            at(1)
        )
    );
    assert!(run_at(&db, &probes, at(2)).is_empty());
    assert_eq!(run_at(&db, &probes, at(1) + EVERY).len(), 1);
}

static MIRROR_ASKED: AtomicU32 = AtomicU32::new(0);

fn answers_and_then_is_unreachable(_: &str) -> Result<Probing, String> {
    match MIRROR_ASKED.fetch_add(1, Ordering::SeqCst) {
        0 => Ok(Probing::NotYet {
            why: String::from("2.0 waits for its mirror"),
        }),
        _ => Err(String::from("the registry is unreachable")),
    }
}

#[test]
fn a_probe_that_errors_keeps_its_last_answer_beside_the_error_however_often_it_errors() {
    let db = Db::new();
    let probes = [Probe::new("mirror", EVERY, answers_and_then_is_unreachable)];
    add(&db, "use foo 2", &[probe("mirror", "foo@2.0")]);
    run_at(&db, &probes, at(1));
    for look in 1..=2 {
        let asked = at(1) + EVERY * look;
        assert_eq!(
            run_at(&db, &probes, asked)[0].probed,
            Probed::CouldNotTell {
                checked_at: asked,
                error: String::from(
                    "the registry is unreachable; the last answer was: 2.0 waits for its mirror"
                ),
            }
        );
    }
}

#[test]
fn a_need_on_a_probe_the_factory_no_longer_registers_shows_why_it_is_never_checked() {
    let db = Db::new();
    let blocked = add(&db, "use foo 2", &[probe("gone", "foo@2.0")]);
    let probes = registered("crate-published", unreachable);
    let ran = run_at(&db, &probes, at(1));
    assert!(
        matches!(&ran[0].probed, Probed::CouldNotTell { error, .. }
            if error.contains("no probe is registered under the name gone: this factory registers crate-published")),
        "{ran:?}"
    );
    assert!(
        run_at(&db, &probes, at(1) + EVERY).is_empty(),
        "the same refusal is written once"
    );
    assert!(claim(&db, at(2)).is_err());
    assert!(!Tracker::new(&mut db.store()).needs(blocked, at(2)).unwrap()[0].met);
}

fn waits_for_its_mirror(_: &str) -> Result<Probing, String> {
    Ok(Probing::NotYet {
        why: String::from("2.0 waits for its mirror"),
    })
}

#[test]
fn a_probe_that_answered_and_is_no_longer_registered_has_its_refusal_written_once() {
    let db = Db::new();
    add(&db, "use foo 2", &[probe("mirror", "foo@2.0")]);
    let probes = [Probe::new("mirror", EVERY, waits_for_its_mirror)];
    run_at(&db, &probes, at(1));
    let others = registered("crate-published", unreachable);
    let refused = run_at(&db, &others, at(2));
    assert!(
        matches!(&refused[0].probed, Probed::CouldNotTell { error, .. }
            if error.contains("no probe is registered under the name mirror")
                && error.ends_with("the last answer was: 2.0 waits for its mirror")),
        "{refused:?}"
    );
    assert_eq!(run_at(&db, &others, at(3)), []);
    assert_eq!(run_at(&db, &others, at(3) + EVERY), []);
}

static BUILD_ASKED: AtomicU32 = AtomicU32::new(0);

fn answers_twice_errs_and_is_met(_: &str) -> Result<Probing, String> {
    match BUILD_ASKED.fetch_add(1, Ordering::SeqCst) {
        0 | 1 | 3 => Ok(Probing::NotYet {
            why: String::from("it builds"),
        }),
        2 => Err(String::from("the registry is unreachable")),
        4 => Ok(Probing::NotYet {
            why: String::from("it uploads"),
        }),
        _ => Ok(Probing::Met {
            detail: String::from("released"),
        }),
    }
}

#[test]
fn a_probe_keeps_when_each_answer_that_differs_from_the_last_was_given() {
    let db = Db::new();
    let probes = [Probe::new("built", EVERY, answers_twice_errs_and_is_met)];
    add(&db, "ship it", &[probe("built", "v2")]);
    for look in 0..6 {
        assert_eq!(run_at(&db, &probes, at(0) + EVERY * look).len(), 1);
    }
    let answers: Vec<(i64, Option<String>)> = db
        .store()
        .sql()
        .unwrap()
        .prepare("SELECT at, why FROM probe_answer ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let given = |look: i32| (at(0) + EVERY * look).as_millisecond();
    assert_eq!(
        answers,
        [
            (given(0), Some(String::from("it builds"))),
            (given(4), Some(String::from("it uploads"))),
            (given(5), None),
        ]
    );
}

#[test]
fn after_releases_a_unit_at_its_time_and_not_before() {
    let db = Db::new();
    let tonight = at(3600);
    let later = add(&db, "run the nightly score", &[On::Time(tonight)]);
    assert!(
        matches!(claim(&db, at(10)), Err(Wait::Blocked { in_flight: 1, .. })),
        "a unit waiting on the clock is not waiting on the owner"
    );
    let needs = Tracker::new(&mut db.store()).needs(later, at(10)).unwrap();
    assert_eq!(
        needs[0].on.to_string(),
        format!("after:{tonight} (not yet)")
    );
    assert!(claim(&db, at(3599)).is_err());
    assert_eq!(claim(&db, tonight), Ok(later));
}

#[test]
fn a_probe_and_a_time_are_written_and_read_back_in_needs() {
    let parsed: On = "probe:crate-published:foo@2.0:linux".parse().unwrap();
    assert_eq!(parsed, probe("crate-published", "foo@2.0:linux"));
    assert_eq!(parsed.to_string(), "probe:crate-published:foo@2.0:linux");
    let time: On = "after:2026-12-10T02:00:00+01:00".parse().unwrap();
    assert_eq!(time, On::Time("2026-12-10T01:00:00Z".parse().unwrap()));
    assert_eq!(time.to_string(), "after:2026-12-10T01:00:00Z");
    for (bad, says) in [
        ("probe:Crate:foo", "is not a probe's name"),
        ("probe:crate-published", "names no argument"),
        ("probe:crate-published:", "an empty argument"),
        ("after:tonight", "is not a time"),
    ] {
        let refused = bad.parse::<On>().unwrap_err();
        assert!(refused.contains(says), "{bad}: {refused}");
    }
    let db = Db::new();
    let unit = add(&db, "use foo 2", &[]);
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    tracker.need(unit, &time, at(1)).unwrap();
    let needs = tracker.need(unit, &parsed, at(1)).unwrap();
    assert_eq!(needs.len(), 2);
    assert!(
        tracker.need(unit, &parsed, at(1)).is_err(),
        "a unit needs one probe with one argument once"
    );
    let left = tracker.unneed(unit, &time, at(1)).unwrap();
    assert_eq!(left.len(), 1);
    assert!(tracker.unneed(unit, &parsed, at(1)).unwrap().is_empty());
}

#[test]
fn a_probe_name_no_probe_is_registered_under_is_refused_naming_the_registered_ones() {
    let on = [probe("crate-publishd", "foo@2.0")];
    let refused = tracker::refuse_unregistered(
        &on,
        &[String::from("crate-published"), String::from("server-up")],
    )
    .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "no probe is registered under the name crate-publishd: this factory registers crate-published, server-up; a factory registers one with Factory::probe"
    );
    let refused = tracker::refuse_unregistered(&on, &[]).unwrap_err();
    assert!(
        refused.to_string().contains("this factory registers none"),
        "{refused}"
    );
    assert!(tracker::refuse_unregistered(&[On::Unit(UnitId(1))], &[]).is_ok());
}

static ASKED_DB: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);
static ASKED_ORDER: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn notes_what_it_finds_while_asked(arg: &str) -> Result<Option<String>, String> {
    let path = ASKED_DB.lock().unwrap().clone().unwrap();
    let found: (Option<String>, Option<i64>) = rusqlite::Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT error, checked_at FROM probe WHERE name = 'slow' AND arg = ?1",
            [arg],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        found.0.as_deref(),
        Some(tracker::STILL_BEING_ASKED),
        "a probe stopped while it is asked leaves this behind, and is not due again before its interval"
    );
    assert!(found.1.is_some());
    ASKED_ORDER.lock().unwrap().push(arg.to_owned());
    Ok(None)
}

#[test]
fn a_probe_being_asked_says_so_and_the_least_recently_asked_goes_first() {
    let db = Db::new();
    *ASKED_DB.lock().unwrap() = Some(db.path.clone());
    let probes = registered("slow", notes_what_it_finds_while_asked);
    add(&db, "first", &[probe("slow", "a")]);
    run_at(&db, &probes, at(1));
    add(&db, "second", &[probe("slow", "b")]);
    run_at(&db, &probes, at(1) + EVERY);
    assert_eq!(
        *ASKED_ORDER.lock().unwrap(),
        vec!["a", "b", "a"],
        "b was never asked, so it goes before a; a probe that hangs past the run's end cannot starve the ones after it"
    );
    let needs = Tracker::new(&mut db.store())
        .needs(UnitId(1), at(1) + EVERY)
        .unwrap();
    assert!(
        matches!(
            &needs[0].on,
            tracker::Needed::Probe {
                probed: Probed::NotYet { .. },
                ..
            }
        ),
        "the answer replaces the note that it was being asked: {needs:?}"
    );
}

fn not_yet(_: &str) -> Result<Option<String>, String> {
    Ok(None)
}

fn always_met(_: &str) -> Result<Option<String>, String> {
    Ok(Some(String::from("released")))
}

#[test]
fn a_probe_checked_an_hour_ahead_is_due_now_and_one_checked_a_second_ahead_waits() {
    for check in [not_yet as ProbeFn, unreachable] {
        for (checked, asked) in [(3600, 1), (1, 0), (-10, 0)] {
            let db = Db::new();
            let probes = registered("released", check);
            add(&db, "ship it", &[probe("released", "v2")]);
            assert_eq!(run_at(&db, &probes, at(checked)).len(), 1);
            assert_eq!(
                run_at(&db, &probes, at(0)).len(),
                asked,
                "checked {checked}s from now"
            );
            assert!(
                run_at(&db, &probes, at(2)).is_empty(),
                "asked once, it waits its interval again"
            );
        }
    }
}

#[test]
fn a_probe_met_an_hour_ahead_stays_met() {
    let db = Db::new();
    add(&db, "ship it", &[probe("released", "v2")]);
    run_at(&db, &registered("released", always_met), at(3600));
    let later = add(&db, "announce it", &[probe("released", "v2")]);
    assert!(run_at(&db, &registered("released", not_yet), at(0)).is_empty());
    assert!(Tracker::new(&mut db.store()).needs(later, at(0)).unwrap()[0].met);
}

#[test]
fn a_probe_checked_an_hour_ahead_is_asked_before_one_checked_long_ago() {
    let db = Db::new();
    let probes = registered("released", not_yet);
    add(&db, "ship a", &[probe("released", "a")]);
    run_at(&db, &probes, at(-3600));
    Tracker::new(&mut db.store())
        .unneed(UnitId(1), &probe("released", "a"), at(-3600))
        .unwrap();
    let ahead = add(&db, "ship b", &[probe("released", "b")]);
    run_at(&db, &probes, at(3600));
    Tracker::new(&mut db.store())
        .need(UnitId(1), &probe("released", "a"), at(0))
        .unwrap();
    assert_eq!(ahead, UnitId(2));
    let asked: Vec<String> = run_at(&db, &probes, at(0))
        .into_iter()
        .map(|ran| ran.arg)
        .collect();
    assert_eq!(asked, ["b", "a"]);
}

static REASONED_ASKED: AtomicU32 = AtomicU32::new(0);

fn says_why_then_met(_: &str) -> Result<tracker::Probing, String> {
    Ok(match REASONED_ASKED.fetch_add(1, Ordering::SeqCst) {
        0 => tracker::Probing::NotYet {
            why: String::from("the release is still building"),
        },
        _ => tracker::Probing::Met {
            detail: String::from("released"),
        },
    })
}

#[test]
fn a_probe_that_says_why_it_is_not_met_shows_the_why_then_is_met() {
    let db = Db::new();
    let probes = vec![Probe::new("released", EVERY, says_why_then_met)];
    add(&db, "ship it", &[probe("released", "v2")]);
    let first = run_at(&db, &probes, at(1));
    assert!(
        matches!(&first[0].probed, Probed::NotYet { why, .. } if why == "the release is still building"),
        "{first:?}"
    );
    assert!(
        first[0]
            .probed
            .to_string()
            .ends_with(": the release is still building"),
        "{}",
        first[0].probed
    );
    let second = run_at(&db, &probes, at(1) + EVERY);
    assert!(
        matches!(&second[0].probed, Probed::Met { detail, .. } if detail == "released"),
        "{second:?}"
    );
}
