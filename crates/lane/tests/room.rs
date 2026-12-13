#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use jobs::Jobs;
use lane::{Clock, Cx, Said};
use os::Memory;
use support::{Harness, SessionPlan, ask, captured};
use tracker::Tracker;

const GIB: u64 = 1 << 30;

fn gib(n: u64) -> Memory {
    Memory::Known { bytes: n * GIB }
}

#[test]
fn a_session_that_needs_more_than_is_left_waits_with_its_claim_kept_and_starts_when_room_appears() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.os.set_available(gib(5));
    let room_at = harness.clock.now() + SignedDuration::from_hours(2);
    let os = harness.os.clone();
    harness.clock.on_sleep(move |now| {
        if now >= room_at {
            os.set_available(gib(20));
        }
    });
    let (said, capture) = captured(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_mins(1);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let mut asked = ask("fix it");
        asked.time_limit = SignedDuration::from_mins(5);
        asked.memory_needed = Some(10 * GIB);
        cx.session(&workspace, &asked).unwrap()
    });
    assert!(matches!(said, Said::Done { .. }), "{said:?}");
    let mut store = harness.store();
    let jobs = Jobs::new(&mut store, &*harness.os).list(None).unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].launched_at, room_at);
    assert_eq!(jobs[0].spec.memory_needed, Some(10 * GIB));
    let unit = Tracker::new(&mut store).show(claim.unit.id).unwrap().0;
    assert_eq!(unit.attempt, claim.attempt);
    assert_eq!(unit.holder.as_deref(), Some("lane"));
    assert!(
        unit.lease_until.unwrap() > room_at,
        "the lease ran out while the step waited: {:?}",
        unit.lease_until
    );
    let waits = capture.named("job.waits_for_room");
    assert_eq!(waits.len(), 12, "once at first, then every ten minutes");
    assert_eq!(waits[0]["needed"], (10 * GIB).to_string());
    assert_eq!(waits[0]["available"], (5 * GIB).to_string());
    assert_eq!(waits[0]["reserve"], (3 * GIB).to_string());
    assert_eq!(waits[0]["left"], (2 * GIB).to_string());
    assert_eq!(waits[0]["waited_ms"], "0");
    assert_eq!(waits[11]["waited_ms"], "6600000");
    let found = capture.named("job.found_room");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["waited_ms"], "7200000");
    assert_eq!(found[0]["job"], jobs[0].id.0.to_string());
}

#[test]
fn a_session_with_no_need_starts_at_once_whatever_is_available() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let started = harness.clock.now();
    let (said, capture) = captured(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        cx.session(&workspace, &ask("fix it")).unwrap()
    });
    assert!(matches!(said, Said::Done { .. }), "{said:?}");
    let mut store = harness.store();
    let jobs = Jobs::new(&mut store, &*harness.os).list(None).unwrap();
    assert_eq!(jobs[0].launched_at, started);
    assert!(capture.named("job.waits_for_room").is_empty());
    assert!(capture.named("job.found_room").is_empty());
}

#[test]
fn a_session_that_takes_a_full_slot_waits_for_another_factorys_job_to_end_and_then_starts() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let machine_file = harness.dir.path().join("machine.toml");
    std::fs::write(&machine_file, "[slots]\nheavy = 1\n").unwrap();
    harness.check_does("cargo build", |_| vec![os::Observed::Running { pid: 7 }]);
    let mut other_factory = store::Store::open(
        &harness.dir.path().join("other.db"),
        uuid::Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0bee_f002),
    )
    .unwrap();
    let theirs = Jobs::new(&mut other_factory, &*harness.os)
        .with_policy(jobs::Policy {
            machine_file: Some(machine_file.clone()),
            ..jobs::Policy::default()
        })
        .launch(
            &jobs::Request {
                command: vec![String::from("cargo"), String::from("build")],
                dir: harness.dir.path().to_path_buf(),
                env: std::collections::BTreeMap::new(),
                output_dir: harness.dir.path().join("other-jobs"),
                memory_max: None,
                memory_needed: None,
                slots: vec![String::from("heavy")],
                stop_timeout: std::time::Duration::from_secs(1),
                time_limit: None,
                tag: None,
            },
            "other factory",
            harness.clock.now(),
        )
        .unwrap();
    let room_at = harness.clock.now() + SignedDuration::from_mins(40);
    let os = harness.os.clone();
    let theirs_name = theirs.name.clone();
    harness.clock.on_sleep(move |now| {
        if now >= room_at {
            os.set(
                &theirs_name,
                os::Observed::Ended(os::End {
                    how: os::How::Exited { code: 0 },
                    ended_at: None,
                    memory_peak: None,
                    cpu_ns: None,
                    timed_out: false,
                }),
            );
        }
    });
    let (said, capture) = captured(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_mins(1);
        setup.settings.machine_file = Some(machine_file.clone());
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let mut asked = ask("fix it");
        asked.slots = vec![String::from("heavy")];
        cx.session(&workspace, &asked).unwrap()
    });
    assert!(matches!(said, Said::Done { .. }), "{said:?}");
    let mut store = harness.store();
    let jobs = Jobs::new(&mut store, &*harness.os).list(None).unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].launched_at, room_at);
    assert_eq!(jobs[0].spec.slots, ["heavy"]);
    let waits = capture.named("job.waits_for_room");
    assert!(
        waits[0]["why"].contains(&format!(
            "the slot heavy is full: 1 of 1 taken, by {}",
            theirs.name
        )),
        "{:?}",
        waits[0]
    );
    assert_eq!(capture.named("job.found_room").len(), 1);
}
