use std::path::Path;
use std::time::Duration;

use os::{ServiceSeen, ServiceState};
use store::Store;
use test_services::{Call, Scripted};
use tracker::{Cursor, NewsKind, Tier};

use super::{Db, NO_SCOPES, at, job_request, members_that_keep_running, read_news, status, up};
use crate::status::outside::{AsksBriefly, Outside};
use crate::status::{Fault, Status};
use crate::up::KeepersService;

const ANOTHER: &str = "wf-keeper-0a1b2c3d";
const FAULT: &str = "keeper_failing:wf-keeper-0a1b2c3d";

fn another(dir: &Path, state: ServiceState, restarts: u32, started: i64) -> ServiceSeen {
    ServiceSeen {
        name: os::JobName::new(ANOTHER).unwrap(),
        state,
        dir: dir.to_owned(),
        command: vec![String::from("/run/toy"), String::from("keep")],
        output: Some(dir.join("keeper.out")),
        restarts,
        waited_to_restart: Duration::from_secs(1500),
        started_at: Some(at(started)),
        changed_at: Some(at(started + 1)),
    }
}

fn fault(shown: &Status) -> Option<&Fault> {
    shown.faults.iter().find(|fault| fault.key == FAULT)
}

fn keeper_looks(db: &Db, os: &Scripted, seconds: &[i64]) {
    let mut store = db.store();
    let output = db.path.with_file_name("jobs");
    let build = os::Build::of(b"the build this test runs");
    let clock = lane::VirtualClock::new(at(seconds[0]));
    let launch = |_: lane::Member, _: &tracker::Run| job_request("member", "/", &output);
    let installed = |_: &Path| Ok(build.clone());
    let mut keeper = lane::Keeper::new(&mut store, os, &clock, &launch, build.clone(), &installed)
        .watching_keepers_of(os);
    for second in seconds {
        lane::Clock::sleep(&clock, at(*second).duration_since(lane::Clock::now(&clock)));
        keeper.keep(&mut || Ok(())).unwrap();
    }
}

fn told(store: &Store, after: Cursor, second: i64) -> (Vec<String>, Cursor) {
    let shown = read_news(store, after, at(second), &std::collections::BTreeMap::new()).unwrap();
    let told = shown
        .items
        .into_iter()
        .filter(|told| told.item.kind == NewsKind::KeeperFailing)
        .map(|told| {
            assert_eq!(told.tier, Tier::Wake);
            assert_eq!(told.item.keeper.as_deref(), Some(ANOTHER));
            told.item.says
        })
        .collect();
    (told, shown.cursor)
}

#[test]
fn another_factorys_keeper_restarted_300_times_is_a_fault_with_its_folder_and_command_told_once() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("keeper.out"), "schema 9 is too new\n").unwrap();
    let os = members_that_keep_running();
    let is = |state, restarts, started| {
        os.set_services(vec![another(dir.path(), state, restarts, started)]);
    };

    is(ServiceState::WaitsToRestart, 300, 9);
    let shown = status(&mut store, &os, at(10), None, &NO_SCOPES, None).unwrap();
    let asked = |call: &&Call| matches!(call, Call::Services(_));
    assert_eq!(os.calls().iter().filter(asked).count(), 1);
    let failing = fault(&shown).unwrap();
    assert_eq!(failing.since, at(9 - 1500));
    for part in [
        format!("cd {} && toy ", dir.path().display()),
        String::from("300 times"),
        String::from("schema 9 is too new"),
    ] {
        assert!(failing.reason.contains(&part), "{part}: {failing:?}");
    }

    keeper_looks(&db, &os, &[10, 12, 71, 140]);
    let looks = os.calls().iter().filter(asked).count() - 1;
    assert_eq!(looks, 3, "the look 2 seconds after the first asks nothing");
    let (first, cursor) = told(&store, Cursor::START, 141);
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].contains(&dir.path().display().to_string()));
    is(ServiceState::Runs, 301, 200);
    keeper_looks(&db, &os, &[201]);
    assert_eq!(told(&store, cursor, 202).0, [""; 0], "it only began to run");

    is(ServiceState::Runs, 0, 200);
    let shown = status(&mut store, &os, at(300), None, &NO_SCOPES, None).unwrap();
    assert_eq!(fault(&shown), None);
    keeper_looks(&db, &os, &[300]);
    assert_eq!(told(&store, Cursor::START, 301).0, [""; 0], "it is over");

    is(ServiceState::GivenUp, 0, 400);
    keeper_looks(&db, &os, &[402, 500]);
    assert_eq!(told(&store, cursor, 501).0.len(), 1, "it failed again");
    os.set_services(Vec::new());
    keeper_looks(&db, &os, &[600]);
    let shown = status(&mut store, &os, at(600), None, &NO_SCOPES, None).unwrap();
    assert_eq!(fault(&shown), None, "it was removed");
    assert_eq!(told(&store, Cursor::START, 601).0, [""; 0]);
}

#[test]
fn restarts_minutes_apart_are_shown_and_two_in_a_day_or_a_closed_runs_keeper_are_not() {
    let db = Db::new();
    let mut store = db.store();
    let dir = tempfile::tempdir().unwrap();
    let os = Scripted::new();
    for (state, restarts, started, shows) in [
        (ServiceState::WaitsToRestart, 8, -290, true),
        (ServiceState::Runs, 8, -1, true),
        (ServiceState::GivenUp, 0, -80_000, true),
        (ServiceState::WaitsToRestart, 2, -3, false),
        (ServiceState::Runs, 2, -3, false),
        (ServiceState::Down, 0, -80_000, false),
    ] {
        os.set_services(vec![another(dir.path(), state, restarts, started)]);
        let shown = status(&mut store, &os, at(0), None, &NO_SCOPES, None).unwrap();
        assert_eq!(fault(&shown).is_some(), shows, "{state:?} {restarts}");
    }
    os.set_services(vec![another(dir.path(), ServiceState::GivenUp, 0, -9)]);
    os.unname_other_factories();
    let shown = status(&mut store, &os, at(0), None, &NO_SCOPES, None).unwrap();
    assert_eq!(fault(&shown), None);
}

#[test]
fn a_factory_with_a_job_runner_of_its_own_asks_the_service_manager_for_no_keepers() {
    let mut store = Db::new().store();
    let dir = tempfile::tempdir().unwrap();
    for (runner, shows) in [
        (Scripted::new(), true),
        (Scripted::called("the supervisor"), false),
    ] {
        let manager = Scripted::new();
        manager.set_services(vec![another(dir.path(), ServiceState::GivenUp, 0, 0)]);
        let service = KeepersService::run_by(manager);
        let os = AsksBriefly::of(&runner, &service);
        let shown = status(&mut store, &os, at(1), None, &NO_SCOPES, None).unwrap();
        assert_eq!(fault(&shown).is_some(), shows);
    }
}

#[test]
fn a_service_manager_that_gives_no_answer_is_asked_once_and_clears_no_keepers_fault() {
    let db = Db::new();
    let mut store = db.store();
    let dir = tempfile::tempdir().unwrap();
    let log = crate::logging::log_path(store.state_dir());
    let mut look = |second, jammed| {
        let manager = Scripted::new();
        manager.set_services(vec![another(dir.path(), ServiceState::GivenUp, 0, 0)]);
        if jammed {
            manager.unreachable("jammed");
        }
        let service = KeepersService::run_by(manager);
        let runner = Scripted::new();
        let os = AsksBriefly::of(&runner, &service);
        let (layer, _guard) =
            logdb::open(&log, "status".into(), |error| panic!("{error}")).unwrap();
        let shown = test_log::captured_by(layer, || {
            status(&mut store, &os, at(second), None, &NO_SCOPES, None).unwrap()
        });
        let not_read: Vec<Outside> = os.not_read().iter().map(|part| part.part).collect();
        (shown, not_read.contains(&Outside::ServiceManager))
    };
    let (unknown, not_read) = look(1, true);
    assert!(not_read && unknown.faults_not_judged.is_empty());
    let (failing, not_read) = look(2, false);
    assert!(!not_read && fault(&failing).is_some());
    for second in [3, 4] {
        let (jammed, not_read) = look(second, true);
        assert!(not_read && fault(&jammed).is_none());
        assert_eq!(jammed.faults_not_judged, [FAULT]);
    }
}

#[test]
fn a_keepers_service_is_among_those_the_watch_asks_for() {
    let store = Db::new().store();
    let name = crate::up::keeper_name(&store).unwrap();
    assert!(name.as_str().starts_with(tracker::KEEPER_PREFIX));
}
