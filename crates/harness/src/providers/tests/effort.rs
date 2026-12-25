use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::Timestamp;
use lane::{Clock, Mode, Plan, Programs};
use mining::StateLog;
use os::Observed;
use test_services::Scripted;
use tracker::{Acting, NewSetting, Runs, SetFor, SettingValue, Unit, UnitId};
use wf::{Cx, Effort, Outcome, Stop};

use super::support::{self, SessionPlan, captured, exited};
use super::{Factory, GATE, hold, maintain, passes, wrote};
use crate::trial_run::log::Told;
use crate::{arm, worker};

fn set(db: &Path, effort: Effort) {
    let id = uuid::Uuid::from_u128(support::STORE_ID);
    let mut store = store::Store::open(db, id).unwrap();
    let overseer = Acting::new("overseer-1", "the plan is nearly spent").unwrap();
    let new = NewSetting {
        worker: None,
        value: SettingValue::Effort(effort),
    };
    Runs::new(&mut store)
        .acting(&overseer)
        .set(SetFor::Unit(UnitId(1)), &[new], support::start())
        .unwrap();
}

thread_local! {
    static HOLDS_ONCE_CLAIMED: Cell<Option<Hold>> = const { Cell::new(None) };
}

struct Hold {
    usage: PathBuf,
    now: Timestamp,
}

fn held_then_maintained(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    if let Some(Hold { usage, now }) = HOLDS_ONCE_CLAIMED.take() {
        hold(&usage, Plan::Claude, now);
    }
    maintain(cx, unit)
}

fn works(factory: &Factory) {
    let programs = Programs::new().with(crate::KIND, held_then_maintained);
    factory.with_setup(|setup| lane::work(setup, &programs, Mode::Once).unwrap());
}

#[test]
fn a_session_counts_under_the_effort_it_started_at_after_a_wait_and_after_its_lane_restarts() {
    let factory = Factory::new(&[], None);
    let harness = &factory.harness;
    let (layer, guard) = logdb::open(
        &wf::log_path(&harness.state_dir),
        "fixture".into(),
        |error| panic!("{error}"),
    )
    .unwrap();

    let db = harness.db.clone();
    let gate_failed = AtomicBool::new(false);
    harness.check_does(GATE, move |_| {
        if gate_failed.swap(true, Ordering::SeqCst) {
            return vec![exited(0)];
        }
        set(&db, Effort::Max);
        vec![exited(1)]
    });
    factory
        .session(wrote())
        .session(SessionPlan {
            then: vec![Observed::Running {
                pid: 5,
                memory_in_use: None,
            }],
            ..SessionPlan::done("hello, world!")
        })
        .session(passes());

    let sessions = |os: &Scripted| {
        let starts = os.starts();
        let of_claude = starts.iter().filter(|spec| spec.command[0] == "claude");
        of_claude.cloned().collect::<Vec<_>>()
    };
    let (os, db) = (Arc::clone(&harness.os), harness.db.clone());
    let [waited, died] = [(); 2].map(|()| AtomicBool::new(false));
    harness.clock.on_sleep(move |_| match &sessions(&os)[..] {
        [] if !waited.swap(true, Ordering::SeqCst) => set(&db, Effort::Low),
        [_, repair] if !died.swap(true, Ordering::SeqCst) => {
            set(&db, Effort::Medium);
            os.set(&repair.name, exited(0));
            panic!("the lane died while its repair session ran");
        }
        _ => {}
    });

    HOLDS_ONCE_CLAIMED.set(Some(Hold {
        usage: factory.usage.clone(),
        now: harness.clock.now(),
    }));
    let (died, _) = captured(|| {
        test_log::captured_by(layer, || {
            let died = catch_unwind(AssertUnwindSafe(|| works(&factory))).is_err();
            works(&factory);
            died
        })
    });
    drop(guard);
    assert!(died);

    let efforts: Vec<Option<String>> = support::starts_of(harness, "claude")[..2]
        .iter()
        .map(|spec| support::arg_after(spec, "--effort").map(String::from))
        .collect();
    assert_eq!(efforts, [Some("low".into()), Some("max".into())]);
    let gathered_before_the_repair: i64 = harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect repair JOIN effect gather
             ON gather.unit = repair.unit AND gather.attempt = repair.attempt AND gather.seq = repair.seq - 1
             WHERE repair.kind = 'session' AND gather.kind = 'gather' AND repair.seq > 1
             AND EXISTS (SELECT 1 FROM effect first WHERE first.kind = 'session' AND first.id < repair.id)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(gathered_before_the_repair, 1);

    let current = arm::named(None).unwrap();
    let print = |effort| current.fingerprint(&worker::claude().effort(effort));
    let given = StateLog::open(&harness.state_dir)
        .unwrap()
        .arms_given()
        .unwrap();
    let counted = Effort::ALL.map(|effort| (effort, given.sessions_started(&print(effort))));
    assert_eq!(
        counted,
        [
            (Effort::Low, 1),
            (Effort::Medium, 0),
            (Effort::High, 0),
            (Effort::Xhigh, 0),
            (Effort::Max, 1),
        ]
    );
    let asked = experiments::Arm {
        name: current.name.clone(),
        fingerprint: print(Effort::High),
    };
    let told = Told::by_what_is_left(&harness.state_dir, &asked);
    assert_eq!(told.arm.fingerprint, print(Effort::Low));
    assert_eq!(told.worker.settings["effort"], "low");
}
