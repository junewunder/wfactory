#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Mode, Programs, VirtualClock};
use machines::unit::State;
use support::{Harness, exited, fix_and_hand_off, fixes_and_writes, starts_of};
use tracker::Tracker;

const UNITS: usize = 6;

struct PausesForReal {
    inner: Arc<VirtualClock>,
}

impl Clock for PausesForReal {
    fn now(&self) -> Timestamp {
        self.inner.now()
    }

    fn awake(&self) -> SignedDuration {
        self.inner.awake()
    }

    fn sleep(&self, _duration: SignedDuration) {
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn two_lanes_and_one_lander_land_every_unit_once_with_one_landing_check_run_each() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    for n in 0..UNITS {
        Tracker::new(&mut harness.store())
            .add(
                &format!("unit {n}"),
                "Make the greeting say hello, world.",
                "unit",
                harness.clock.now(),
            )
            .unwrap();
        harness.plan(fixes_and_writes(&format!("file-{n}.txt")));
    }
    let lander_clock = PausesForReal {
        inner: harness.clock.clone(),
    };
    let (lanes, landed) = std::thread::scope(|scope| {
        let lanes: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|holder| {
                let harness = &harness;
                scope.spawn(move || {
                    let mut store = harness.store();
                    let mut setup = harness.setup(&mut store, &harness.worker);
                    setup.settings.holder = String::from(holder);
                    lane::work(
                        &mut setup,
                        &Programs::new().with("unit", fix_and_hand_off),
                        Mode::UntilEmpty,
                    )
                    .unwrap()
                })
            })
            .collect();
        let lander = scope.spawn(|| {
            let mut store = harness.store();
            let mut setup = harness.setup_on(&mut store, &harness.worker, &lander_clock);
            setup.settings.holder = String::from(lane::LANDER_HOLDER);
            lane::land_queue(
                &mut setup,
                lane::serial,
                &lane::LanderOf::Branch,
                Mode::UntilEmpty,
            )
            .unwrap()
        });
        let lanes: Vec<Vec<lane::Settled>> =
            lanes.into_iter().map(|lane| lane.join().unwrap()).collect();
        (lanes, lander.join().unwrap())
    });
    let worked: usize = lanes.iter().map(Vec::len).sum();
    assert_eq!(worked, UNITS, "{lanes:?}");
    assert!(
        lanes
            .iter()
            .flatten()
            .all(|settled| settled.outcome_name() == "handed_off"),
        "{lanes:?}"
    );
    assert_eq!(landed.len(), UNITS, "{landed:?}");
    assert!(
        landed.iter().all(|one| one.outcome_name() == "landed"),
        "{landed:?}"
    );
    let units = Tracker::new(&mut harness.store()).list(None).unwrap();
    for unit in &units {
        assert_eq!((unit.state, unit.attempt), (State::Done, 1), "{unit:?}");
    }
    let lands: i64 = harness
        .sql()
        .query_row(
            "SELECT count(*) FROM transition WHERE machine = 'unit' AND event = 'land'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(lands, i64::try_from(UNITS).unwrap());
    let rebases: i64 = harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect WHERE kind = 'rebase'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rebases, i64::try_from(UNITS).unwrap());
    assert_eq!(starts_of(&harness, "suite").len(), UNITS);
    let subjects = support::git(&harness.origin, &["log", "--format=%s", "main"]);
    assert_eq!(subjects.lines().count(), UNITS + 1, "{subjects}");
    for n in 0..UNITS {
        assert_eq!(
            support::remote_file(&harness, &format!("file-{n}.txt")),
            format!("file-{n}.txt")
        );
    }
}
