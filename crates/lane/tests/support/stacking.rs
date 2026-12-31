#![allow(dead_code)]

use lane::{Clock, LanderSettled, Mode, Programs, Settings};
use machines::unit::State;
use tracker::{Tracker, UnitId};

use crate::support::{Harness, SessionPlan, exited, fix_and_hand_off};

pub fn hands_off(plans: Vec<SessionPlan>) -> Harness {
    hands_off_in(Harness::new(), plans)
}

pub fn hands_off_in(harness: Harness, plans: Vec<SessionPlan>) -> Harness {
    hands_off_more(&harness, plans);
    harness
}

pub fn hands_off_more(harness: &Harness, plans: Vec<SessionPlan>) {
    harness.check_ends("suite", vec![exited(0)]);
    for (at, plan) in plans.into_iter().enumerate() {
        Tracker::new(&mut harness.store())
            .add(
                &format!("change {at}"),
                "Make the greeting say hello, world.",
                "unit",
                harness.clock.now(),
            )
            .unwrap();
        harness.plan(plan);
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let programs = Programs::new().with("unit", fix_and_hand_off);
        let settled = lane::work(&mut setup, &programs, Mode::Once).unwrap();
        assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    }
}

pub fn land_on(harness: &Harness, clock: &dyn Clock, mode: Mode, most: u32) -> Vec<LanderSettled> {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings = Settings {
        holder: String::from(lane::LANDER_HOLDER),
        lands_in_stacks_of: most,
        ..setup.settings
    };
    lane::land_queue(&mut setup, lane::serial, &lane::LanderOf::Branch, mode).unwrap()
}

pub fn state(harness: &Harness, unit: i64) -> State {
    Tracker::new(&mut harness.store())
        .show(UnitId(unit))
        .unwrap()
        .0
        .state
}

pub fn suite_fails_beside(harness: &Harness, file: &'static str) {
    harness.check_does("suite", move |spec| {
        vec![exited(i32::from(spec.dir.join(file).exists()))]
    });
}
