#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};

use jiff::SignedDuration;
use lane::{Clock, Cx, Mode, Outcome, Programs, Stop};
use os::Observed;
use support::{Harness, PanicAt, quiet_crashes, run_check};
use tracker::Tracker;

fn runs(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ran = cx.run(
        &workspace,
        lane::Run {
            name: String::from("score"),
            command: vec![String::from("score")],
            time_limit: SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        },
    )?;
    Ok(Outcome::Finished {
        note: ran.how.to_string(),
    })
}

fn measures(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let measured = cx.measure(&workspace, &[run_check("score", "score")])?;
    Ok(Outcome::Finished {
        note: serde_json::to_string(&measured[0].judged).unwrap(),
    })
}

fn world(kind: &str) -> Harness {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends(
        "score",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    Tracker::new(&mut harness.store())
        .add("score the build", "", kind, harness.clock.now())
        .unwrap();
    harness
}

fn work(harness: &Harness, clock: &dyn Clock) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.poll = SignedDuration::from_mins(1);
    lane::work(
        &mut setup,
        &Programs::new()
            .with("runs", runs)
            .with("measures", measures),
        Mode::UntilEmpty,
    )
    .unwrap()
}

fn finished_note(harness: &Harness) -> String {
    let note: String = harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'unit' AND event = 'finish'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    note.strip_prefix("finished: ").unwrap().to_owned()
}

fn stopped_past_limit_before_its_step_ended(harness: &Harness) -> bool {
    harness
        .sql()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM transition WHERE machine = 'job' AND event = 'stop')
               AND EXISTS (SELECT 1 FROM effect WHERE kind IN ('run', 'check') AND result IS NULL)",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn a_crash_between_the_stop_and_the_steps_end_still_reads_as_past_its_limit(kind: &str) -> String {
    quiet_crashes();
    let baseline = world(kind);
    let counting = PanicAt {
        inner: baseline.clock.clone(),
        calls: AtomicU32::new(0),
        at: None,
    };
    work(&baseline, &counting);
    let expected = finished_note(&baseline);
    let n = counting.calls.load(Ordering::SeqCst);
    let mut in_the_window = 0;
    for k in 0..n {
        let harness = world(kind);
        let crashing = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at: Some(k),
        };
        assert!(catch_unwind(AssertUnwindSafe(|| work(&harness, &crashing))).is_err());
        if !stopped_past_limit_before_its_step_ended(&harness) {
            continue;
        }
        in_the_window += 1;
        work(&harness, &*harness.clock);
        assert_eq!(
            finished_note(&harness),
            expected,
            "crash at clock read {k} of {n}"
        );
    }
    assert!(
        in_the_window > 0,
        "no crash fell between the stop and the step's end"
    );
    expected
}

#[test]
fn a_run_stopped_past_its_limit_reads_as_timed_out_after_a_crash_before_its_step_ended() {
    let note = a_crash_between_the_stop_and_the_steps_end_still_reads_as_past_its_limit("runs");
    assert_eq!(note, lane::past_its_limit(SignedDuration::from_mins(5)));
}

#[test]
fn a_check_stopped_past_its_limit_fails_after_a_crash_before_its_step_ended() {
    let note = a_crash_between_the_stop_and_the_steps_end_still_reads_as_past_its_limit("measures");
    let judged: serde_json::Value = serde_json::from_str(&note).unwrap();
    assert_eq!(judged["verdict"], "fail", "{judged}");
}
