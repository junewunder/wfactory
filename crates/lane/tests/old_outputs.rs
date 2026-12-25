#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;

use jiff::SignedDuration;
use jobs::{JobId, Jobs, OUTPUTS_CUT_EVENT, OutputsKept, Request};
use lane::{Clock, Cx, Mode, Outcome, Programs, Stop, Wait};
use os::Observed;
use support::{Harness, captured, exited};
use tracker::{On, Tracker, Unit};

const LARGE: usize = 100_000;
const WAITED_FOR: JobId = JobId(1);

fn waits_for_the_first_job(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    cx.wait_on(Wait::on([On::Job(WAITED_FOR)]))?;
    Ok(Outcome::Finished {
        note: String::from("it ended"),
    })
}

fn output(harness: &Harness, id: JobId) -> PathBuf {
    harness
        .state_dir
        .join(lane::JOBS_DIR)
        .join(format!("{id}.out"))
}

fn launched(harness: &Harness, tag: Option<String>) -> JobId {
    harness.check_ends(
        "prints",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let request = Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("prints")],
        dir: harness.root.clone(),
        env: Default::default(),
        output_dir: harness.state_dir.join(lane::JOBS_DIR),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: std::time::Duration::from_secs(1),
        time_limit: None,
        tag,
    };
    std::fs::create_dir_all(&request.output_dir).unwrap();
    let mut store = harness.store();
    let job = Jobs::new(&mut store, &*harness.os)
        .launch(&request, "lane", harness.clock.now())
        .unwrap();
    std::fs::write(output(harness, job.id), "x".repeat(LARGE)).unwrap();
    job.id
}

fn ends(harness: &Harness, id: JobId) {
    let mut store = harness.store();
    let mut jobs = Jobs::new(&mut store, &*harness.os);
    let name = jobs.show(id).unwrap().0.name;
    harness.os.set(&name, exited(0));
    let ended = jobs.observe(id, harness.clock.now()).unwrap();
    assert!(ended.ended_at.is_some(), "{ended:?}");
}

fn days_pass(harness: &Harness, days: i64) {
    harness.clock.advance(SignedDuration::from_hours(24 * days));
}

fn is_whole(harness: &Harness, id: JobId) -> bool {
    std::fs::metadata(output(harness, id)).unwrap().len() == LARGE as u64
}

#[test]
fn tidy_cuts_old_outputs_but_those_a_unit_waits_for_or_an_attempt_may_read_again() {
    let harness = Harness::new();
    let waited_for = launched(&harness, None);
    assert_eq!(waited_for, WAITED_FOR);
    Tracker::new(&mut harness.store())
        .add("wait for it", "", "waits", harness.clock.now())
        .unwrap();
    let programs = Programs::new().with("waits", waits_for_the_first_job);
    let mut store = harness.store();
    let settled = lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &programs,
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "suspended", "{settled:?}");

    let claim = harness.claim("under way");
    let step_of = |attempt: u32| Some(format!("t{}.a{attempt}.s0", claim.unit.id));
    let of_the_attempt = launched(&harness, step_of(claim.attempt));
    let of_no_attempt = launched(&harness, step_of(0));
    let of_nobody = launched(&harness, None);
    for id in [waited_for, of_the_attempt, of_no_attempt, of_nobody] {
        ends(&harness, id);
    }
    days_pass(&harness, 15);
    let yesterdays = launched(&harness, None);
    ends(&harness, yesterdays);
    days_pass(&harness, 1);

    let mut setup = harness.setup(&mut store, &harness.worker);
    let (tidied, log) = captured(|| lane::tidy(&mut setup).unwrap());
    let whole = [
        waited_for,
        of_the_attempt,
        yesterdays,
        of_no_attempt,
        of_nobody,
    ]
    .map(|id| is_whole(&harness, id));
    assert_eq!(whole, [true, true, true, false, false]);
    assert_eq!(tidied.outputs_cut.files, 2);
    assert_eq!(log.named(OUTPUTS_CUT_EVENT).len(), 1);

    setup.settings.job_outputs_kept = OutputsKept {
        at_most: 1,
        ..setup.settings.job_outputs_kept
    };
    assert_eq!(lane::tidy(&mut setup).unwrap().outputs_cut.files, 1);
    assert!(!is_whole(&harness, yesterdays));
    assert!(is_whole(&harness, waited_for));
    assert!(is_whole(&harness, of_the_attempt));
}
