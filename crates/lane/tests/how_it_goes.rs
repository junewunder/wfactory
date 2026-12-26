#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::{Duration, SystemTime};

use jiff::SignedDuration;
use jobs::JobId;
use lane::{Began, Clock, JobStart};
use support::owner_session::{GATE, OwnerSession, RUNNING};
use support::{Harness, exited};

const NOW: SignedDuration = SignedDuration::ZERO;
const NO_EARLIER: &str = "Its command has no earlier good run.";

fn that_runs() -> Harness {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    harness
}

fn starts(session: &mut OwnerSession<'_>) -> JobStart {
    session.with_runner(|scope, runner, _, unanswered| {
        scope
            .start_job(runner, "gate as a job", NOW, unanswered)
            .unwrap()
    })
}

fn looks_at(session: &mut OwnerSession<'_>, job: JobId) -> String {
    session.with_runner(|scope, runner, _, unanswered| {
        scope
            .job(runner, job, NOW, unanswered)
            .unwrap()
            .in_owner_words()
    })
}

fn latest(harness: &Harness) -> os::JobSpec {
    harness.os.starts().last().unwrap().clone()
}

fn minutes_pass(harness: &Harness, minutes: i64) {
    harness.clock.advance(SignedDuration::from_mins(minutes));
}

fn uses(harness: &Harness, millis: u64) {
    let name = latest(harness).name;
    harness
        .os
        .set_cpu_used(&name, Duration::from_millis(millis));
}

fn prints(harness: &Harness, text: &str) -> String {
    let output = latest(harness).output;
    std::fs::write(&output, text).unwrap();
    let now = harness.clock.now();
    std::fs::File::options()
        .append(true)
        .open(&output)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::try_from(now.as_duration()).unwrap())
        .unwrap();
    now.to_string()
}

fn says(said: &str, facts: &[&str]) {
    for fact in facts {
        assert!(said.contains(fact), "{fact:?} is not in: {said}");
    }
    for word in said.split(|letter: char| !letter.is_alphabetic()) {
        assert!(
            !["stuck", "hang", "hangs", "hanging", "hung"].contains(&word),
            "{word:?} is in: {said}"
        );
    }
}

#[test]
fn each_answer_gives_the_shortest_and_longest_of_the_earlier_good_runs_or_says_there_is_none() {
    let harness = that_runs();
    let mut session = OwnerSession::of(&harness);
    for minutes in [4, 3, 6] {
        let started = starts(&mut session);
        if minutes == 4 {
            says(&started.in_words(), &[NO_EARLIER]);
            says(&started.in_owner_words("wait"), &[NO_EARLIER]);
            says(
                &looks_at(&mut session, started.job().unwrap()),
                &[NO_EARLIER],
            );
        }
        minutes_pass(&harness, minutes);
        harness.os.set(&latest(&harness).name, exited(0));
        looks_at(&mut session, started.job().unwrap());
    }
    let took = "Its last 3 good runs took 3m to 6m.";
    let started = starts(&mut session);
    assert!(
        matches!(
            &started,
            JobStart::Started {
                began: Began::Now { .. },
                ..
            }
        ),
        "{started:?}"
    );
    says(&started.in_owner_words("wait"), &[took]);
    says(&looks_at(&mut session, started.job().unwrap()), &[took]);
    says(&session.looks().in_words(), &[took]);
}

#[test]
fn a_job_that_sleeps_shows_no_processor_time_since_the_last_look_and_when_it_last_printed() {
    let harness = that_runs();
    let mut session = OwnerSession::of(&harness);
    let job = starts(&mut session).job().unwrap();
    let printed_at = prints(&harness, "waiting\n");
    uses(&harness, 4_200);
    minutes_pass(&harness, 2);
    says(
        &looks_at(&mut session, job),
        &[
            "It used 4s 200ms of processor time since it started.",
            &format!("Its output last grew at {printed_at}, 2m ago."),
        ],
    );
    minutes_pass(&harness, 5);
    says(
        &looks_at(&mut session, job),
        &[
            "It used no processor time since the last look, 5m ago.",
            &format!("Its output last grew at {printed_at}, 7m ago."),
        ],
    );
}

#[test]
fn a_check_that_computes_and_prints_nothing_shows_the_processor_time_it_used() {
    let harness = that_runs();
    let mut session = OwnerSession::of(&harness);
    session.looks();
    uses(&harness, 30_000);
    let first = session.looks().in_words();
    says(
        &first,
        &[
            "It used 30s of processor time since it started.",
            "It has printed nothing yet.",
        ],
    );
    minutes_pass(&harness, 5);
    uses(&harness, 330_000);
    says(
        &session.looks().in_words(),
        &[
            "It used 5m of processor time since the last look, 5m ago.",
            "It has printed nothing yet.",
        ],
    );
}

#[test]
fn processor_time_that_cannot_be_read_is_said_to_be_unread_and_is_no_zero() {
    let harness = that_runs();
    let mut session = OwnerSession::of(&harness);
    let job = starts(&mut session).job().unwrap();
    let unread = "How much processor time it used cannot be read: ";
    let not_given = looks_at(&mut session, job);
    says(&not_given, &[unread]);
    assert!(!not_given.contains("no processor time"), "{not_given}");
    uses(&harness, 1_000);
    looks_at(&mut session, job);
    harness.os.unreachable("no answer\nin 5s.");
    let unanswered = looks_at(&mut session, job);
    says(&unanswered, &[unread, "no answer in 5s. "]);
    assert!(!unanswered.contains("no processor time"), "{unanswered}");
    harness.os.reachable();
    says(
        &looks_at(&mut session, job),
        &["It used 1s of processor time since it started."],
    );
}

#[test]
fn start_job_names_the_other_runner_instead_of_reporting_the_owners_job_still_running() {
    let harness = that_runs();
    let mut session = OwnerSession::of(&harness);
    let job = starts(&mut session).job().unwrap();
    looks_at(&mut session, job);
    let refused = session.refused_under_the_supervisor(|scope, runner, _, unanswered| {
        scope.start_job(runner, "gate as a job", NOW, unanswered)
    });
    support::left_running_under_systemd(&harness, job, &refused);
    assert_eq!(starts(&mut session).job(), Some(job));
    assert_eq!(session.started(), 1);
}

#[test]
fn a_job_asked_for_while_it_runs_is_answered_with_how_long_it_has_run_and_what_it_did() {
    let harness = that_runs();
    let mut session = OwnerSession::of(&harness);
    let job = starts(&mut session).job().unwrap();
    uses(&harness, 5_000);
    minutes_pass(&harness, 12);
    let again = starts(&mut session);
    assert_eq!(again.job(), Some(job));
    for said in [again.in_words(), again.in_owner_words("wait")] {
        says(
            &said,
            &[
                "not started again: ",
                "12m ago.",
                NO_EARLIER,
                "It used 5s of processor time since it started.",
                "It has printed nothing yet.",
            ],
        );
    }
    assert_eq!(harness.os.starts().len(), 1);
}
