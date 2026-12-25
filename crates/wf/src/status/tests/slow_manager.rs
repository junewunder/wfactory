use std::path::Path;
use std::time::Duration;

use os::{Os, SlowManager, Systemd, UnitsHeld};
use store::Store;
use test_services::{Call, Scripted};
use tracker::{Cursor, NewsKind, Tier};

use super::{
    Clock, Db, NO_SCOPES, VirtualClock, WAIT, at, job_request, members_that_keep_running,
    read_news, status, up, wait_for_news,
};
use crate::status::outside::AsksBriefly;
use crate::status::{Fault, Status};
use crate::up::KeepersService;

const FAULT: &str = "service_manager_slow";
const CLEARS: &str = "`systemctl --user reset-failed 'wf-*'`";
const NO_ANSWER_WITHIN: Duration = Duration::from_millis(100);

fn fault(shown: &Status) -> Option<&Fault> {
    shown.faults.iter().find(|fault| fault.key == FAULT)
}

fn slow(units: Option<UnitsHeld>) -> SlowManager {
    SlowManager {
        since: at(2),
        last_unanswered: at(9),
        unanswered: 7,
        units,
    }
}

fn held(units: u64, failed: u64) -> UnitsHeld {
    UnitsHeld {
        units,
        failed,
        counted_at: at(8),
    }
}

fn keeper_looks(db: &Db, os: &Scripted, seconds: &[i64]) {
    let mut store = db.store();
    let output = db.path.with_file_name("jobs");
    let build = os::Build::of(b"the build this test runs");
    let clock = VirtualClock::new(at(seconds[0]));
    let launch = |_: lane::Member, _: &tracker::Run| job_request("member", "/", &output);
    let installed = |_: &Path| Ok(build.clone());
    let mut keeper = lane::Keeper::new(&mut store, os, &clock, &launch, build.clone(), &installed);
    for second in seconds {
        clock.sleep(at(*second).duration_since(clock.now()));
        keeper.keep(&mut || Ok(())).unwrap();
    }
}

fn told(store: &Store, second: i64) -> Vec<String> {
    let none = std::collections::BTreeMap::new();
    read_news(store, Cursor::START, at(second), &none)
        .unwrap()
        .items
        .into_iter()
        .filter(|told| told.item.kind == NewsKind::ServiceManagerSlow)
        .map(|told| {
            assert_eq!(told.tier, Tier::Wake);
            told.item.says
        })
        .collect()
}

#[test]
fn a_manager_that_never_answers_is_a_fault_beside_the_rest_of_status_and_one_slow_call_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let hangs = dir.path().join("systemctl");
    os::write_program(&hangs, "#!/bin/sh\nexec sleep 60\n").unwrap();
    let manager = Systemd::new()
        .with_systemctl(&hangs)
        .with_limit(NO_ANSWER_WITHIN)
        .counting_calls_unanswered_within(NO_ANSWER_WITHIN)
        .admitting_apart_in(dir.path());
    let db = Db::new();
    let mut store = db.store();
    super::add(&mut store, "read the grammar", &[], 0);
    let service = KeepersService::run_by(Scripted::new());
    let mut look = || {
        let os = AsksBriefly::of(&manager, &service);
        let shown = status(&mut store, &os, at(1), None, &NO_SCOPES, None).unwrap();
        (shown, os.not_read())
    };

    assert!(manager.names("wf-").is_err());
    assert_eq!(fault(&look().0), None, "one read got no answer");

    for _ in 0..2 {
        assert!(manager.names("wf-").is_err());
    }
    let (shown, not_read) = look();
    let reason = &fault(&shown).unwrap().reason;
    assert!(
        reason.contains("not said how many units") && reason.contains(CLEARS),
        "{reason}"
    );
    assert_eq!(shown.queue.takeable.len(), 1, "the rest is still shown");
    assert_eq!(not_read.len(), 1, "{not_read:?}");
}

#[test]
fn the_fault_has_the_counts_read_now_or_else_the_last_ones_and_goes_with_the_slowness() {
    let mut store = Db::new().store();
    let os = Scripted::new();
    os.set_units_held(Some(held(812, 296)));
    let shown = status(&mut store, &os, at(10), None, &NO_SCOPES, None).unwrap();
    assert_eq!(fault(&shown), None);
    assert!(
        !os.calls().contains(&Call::UnitsHeld),
        "a manager that answers in time is asked for no counts"
    );

    os.set_slow_manager(Some(slow(Some(held(700, 200)))));
    let shown = status(&mut store, &os, at(10), None, &NO_SCOPES, None).unwrap();
    let now = fault(&shown).unwrap();
    assert_eq!(now.since, at(2));
    assert!(now.reason.contains("held 812 units"), "{now:?}");
    assert!(now.reason.contains("296 of them had failed"), "{now:?}");

    os.set_units_held(None);
    let shown = status(&mut store, &os, at(10), None, &NO_SCOPES, None).unwrap();
    let last = fault(&shown).unwrap();
    assert!(last.reason.contains("held 700 units"), "{last:?}");

    os.set_slow_manager(None);
    let shown = status(&mut store, &os, at(11), None, &NO_SCOPES, None).unwrap();
    assert_eq!(fault(&shown), None);

    let another = Scripted::called("the supervisor");
    another.set_slow_manager(Some(slow(None)));
    let shown = status(&mut store, &another, at(11), None, &NO_SCOPES, None).unwrap();
    assert_eq!(fault(&shown), None);
}

#[test]
fn a_wait_for_news_ends_once_for_a_slow_manager_until_it_was_over_and_is_slow_again() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let os = members_that_keep_running();
    os.set_slow_manager(Some(slow(None)));
    os.set_units_held(Some(held(812, 296)));
    keeper_looks(&db, &os, &[10, 12, 71, 140]);
    let counts = |call: &&Call| **call == Call::UnitsHeld;
    assert_eq!(os.calls().iter().filter(counts).count(), 1);
    let first = told(&store, 141);
    assert_eq!(first.len(), 1, "{first:?}");
    for part in ["812 units", "296 of them", CLEARS] {
        assert!(first[0].contains(part), "{part}: {first:?}");
    }

    let waits = |after: Cursor, second: i64| {
        let clock = VirtualClock::new(at(second));
        let none = std::collections::BTreeMap::new();
        wait_for_news(&store, after, WAIT, &clock, &none, &|| {}).unwrap()
    };
    let woken = waits(Cursor::START, 150);
    assert!(woken.woke);
    keeper_looks(&db, &os, &[900]);
    assert!(!waits(woken.cursor, 901).woke, "it was told already");

    os.set_slow_manager(None);
    keeper_looks(&db, &os, &[1300]);
    assert_eq!(told(&store, 1301), [""; 0], "it is over");

    let mut again = slow(None);
    again.since = at(1400);
    os.set_slow_manager(Some(again.clone()));
    keeper_looks(&db, &os, &[1401]);
    assert_eq!(told(&store, 1402).len(), 1);
    again.since = at(5000);
    os.set_slow_manager(Some(again));
    keeper_looks(&db, &os, &[5001]);
    let anew = told(&store, 5002);
    assert_eq!(anew.len(), 1, "no keeper saw it end, but this is another");
    assert_ne!(anew, first);
}
