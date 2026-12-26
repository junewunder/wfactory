use std::path::Path;
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Handing, Prompted, Run, Submitter};
use os::Memory;
use serde_json::{Value, json};
use test_services::{Scripted, until};
use tracker::Tracker;

use super::super::for_tests::{every_job_runs, job, lane_session, owner_session, serving};
use super::super::{JobTarget, Served, Server};
use crate::SystemClock;
use crate::room_waits::RoomWaits;

const HOLDER: &str = "a-session";

fn has_memory(os: &Scripted, bytes: u64) {
    os.set_available(Memory::Known { bytes });
}

fn frees_memory(os: &Scripted) {
    has_memory(os, 64 << 30);
}

fn full_machine() -> Arc<Scripted> {
    let os = Arc::new(every_job_runs());
    has_memory(&os, 0);
    os
}

fn heavy(name: &str, time_limit: SignedDuration) -> Run {
    Run {
        name: String::from(name),
        command: vec![String::from(name)],
        time_limit,
        memory_needed: Some(1 << 30),
        ..job()
    }
}

fn session<'a>(state: &Path, os: &'a Arc<Scripted>, time_limit: SignedDuration) -> Server<'a> {
    serves(owner_session(false), state, os, time_limit)
}

fn serves<'a>(
    mut session: Served,
    state: &Path,
    os: &'a Arc<Scripted>,
    time_limit: SignedDuration,
) -> Server<'a> {
    if let Served::Owner(owner) = &mut session {
        let light = Run {
            name: String::from("light"),
            command: vec![String::from("light")],
            time_limit: SignedDuration::from_mins(30),
            ..job()
        };
        owner.scope.may_start = vec![heavy("build", time_limit), heavy("test", time_limit), light];
    }
    let mut server = serving(session, state, os);
    let (state, opened) = (state.to_path_buf(), os.clone());
    server.room_waits = Some(RoomWaits::in_threads_that_open(move || {
        let store = crate::commands::open_store(&state, Timestamp::UNIX_EPOCH)?;
        Ok((store, opened.clone()))
    }));
    server
}

fn test_takes_a_word() -> JobTarget {
    JobTarget {
        job: String::from("test"),
        description: String::from("a word"),
        args: |_, target| Ok(vec![target.to_owned()]),
    }
}

fn takes_a_unit(state: &Path) {
    let mut store = crate::commands::open_store(state, Timestamp::UNIX_EPOCH).unwrap();
    let now = SystemClock.now();
    let mut tracker = Tracker::new(&mut store);
    let unit = tracker.add("a unit", "", "unit", now).unwrap();
    tracker
        .take_unit(unit, HOLDER, SignedDuration::from_hours(1), now)
        .unwrap()
        .unwrap();
    let step = "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'session', '{}', 0)";
    store.sql().unwrap().execute(step, []).unwrap();
}

fn session_that_holds_the_unit<'a>(state: &Path, os: &'a Arc<Scripted>) -> Server<'a> {
    let mut session = owner_session(true);
    let may_start = ["build", "test"].map(|name| heavy(name, minutes(30)));
    let Served::Lane(scope) = lane_session(Submitter::Session, may_start.to_vec()) else {
        panic!("a lane's session");
    };
    if let Served::Owner(owner) = &mut session
        && let Some(taking) = &mut owner.taking
    {
        taking.holder = Some(String::from(HOLDER));
        taking.handover.set(Handing::Prompt(Box::new(Prompted {
            unit: scope.unit,
            attempt: scope.attempt,
            effect: scope.effect,
            session: scope.session,
            prompt: String::from("mend it"),
            ask: scope.ask,
            workspace: scope.workspace,
        })));
    }
    serves(session, state, os, minutes(30))
}

fn minutes(minutes: i64) -> SignedDuration {
    SignedDuration::from_mins(minutes)
}

fn start(server: &mut Server<'_>, arguments: Value) -> String {
    let answer = server.start_job(arguments).within_limit();
    assert!(!answer.refused, "{}", answer.text);
    answer.text
}

fn stands(server: &mut Server<'_>, name: &str) -> String {
    let asked = json!({"name": name, "wait_seconds": 0});
    let answer = server.job(asked).within_limit();
    assert!(!answer.refused, "{}", answer.text);
    answer.text
}

fn commands(os: &Scripted) -> Vec<String> {
    let mut commands: Vec<String> = os
        .starts()
        .iter()
        .map(|spec| spec.command.join(" "))
        .collect();
    commands.sort();
    commands
}

#[test]
fn a_server_that_is_busy_with_another_call_starts_the_job_that_waits() {
    let state = tempfile::tempdir().unwrap();
    let os = full_machine();
    let mut server = session(state.path(), &os, minutes(30));
    let waits = start(&mut server, json!({"name": "build"}));
    assert!(
        waits.starts_with("the job build waits for room since ")
            && waits.contains("it needs 1.0 GiB free"),
        "{waits}"
    );
    assert_eq!(stands(&mut server, "build"), waits);
    start(&mut server, json!({"name": "light"}));
    assert_eq!(commands(&os), ["light"]);

    frees_memory(&os);
    let busy = server
        .job(json!({"name": "light", "wait_seconds": 5}))
        .within_limit();
    assert!(busy.text.contains("still running"), "{}", busy.text);
    assert_eq!(commands(&os), ["build", "light"]);
    let found = stands(&mut server, "build");
    assert!(found.contains("the job build (job 2)"), "{found}");
    let again = start(&mut server, json!({"name": "build"}));
    assert!(again.starts_with("not started again"), "{again}");
}

#[test]
fn a_job_that_waits_is_asked_for_again_inside_a_hold_and_starts_or_is_refused_as_that_call_says() {
    let state = tempfile::tempdir().unwrap();
    let os = full_machine();
    let mut server = session(state.path(), &os, minutes(30));
    start(&mut server, json!({"name": "build"}));
    let inside = server
        .start_job(json!({"name": "build", "inside": 9}))
        .within_limit();
    assert!(
        inside.refused && inside.text.contains("job 9: no such job"),
        "{}",
        inside.text
    );
    assert!(os.starts().is_empty());
}

#[test]
fn jobs_of_one_name_on_two_targets_wait_apart_and_both_start() {
    let state = tempfile::tempdir().unwrap();
    let os = full_machine();
    let targets = [test_takes_a_word().into()];
    let mut server = session(state.path(), &os, minutes(30));
    server.job_targets = &targets;
    for target in ["one", "two"] {
        let waits = start(&mut server, json!({"name": "test", "target": target}));
        assert!(
            waits.starts_with(&format!("the job test {target} waits for room")),
            "{waits}"
        );
    }
    let both = server
        .job(json!({"name": "test", "wait_seconds": 0}))
        .within_limit();
    assert!(
        both.refused && both.text.contains(r#""test one", "test two""#),
        "{}",
        both.text
    );
    frees_memory(&os);
    until("both to start", || os.starts().len() == 2);
    assert_eq!(commands(&os), ["test one", "test two"]);
}

#[test]
fn a_wait_ends_at_the_jobs_time_limit_and_the_job_can_be_asked_for_again() {
    let state = tempfile::tempdir().unwrap();
    let os = full_machine();
    let mut server = session(state.path(), &os, SignedDuration::from_secs(4));
    start(&mut server, json!({"name": "build"}));
    let waits = server.room_waits.clone().unwrap();
    until("the wait to end", || waits.waiting().is_empty());
    let ended = stands(&mut server, "build");
    assert!(
        ended.starts_with("the job build has not started") && ended.contains("again"),
        "{ended}"
    );
    frees_memory(&os);
    let started = start(&mut server, json!({"name": "build"}));
    assert!(started.starts_with("started the job build"), "{started}");
}

#[test]
fn nothing_starts_once_the_session_has_ended() {
    let state = tempfile::tempdir().unwrap();
    let os = full_machine();
    let mut server = session(state.path(), &os, minutes(30));
    start(&mut server, json!({"name": "build"}));
    let waits = server.room_waits.clone().unwrap();
    waits.end("the session ended");
    frees_memory(&os);
    until("the wait's thread to end", || {
        waits.has_no_start_under_way()
    });
    let refused = server.start_job(json!({"name": "test"})).within_limit();
    assert!(refused.refused, "{}", refused.text);
    assert!(os.starts().is_empty());
}

#[test]
fn the_server_that_takes_over_goes_on_with_a_wait_from_when_it_was_asked_for() {
    let state = tempfile::tempdir().unwrap();
    let os = full_machine();
    let mut before = session(state.path(), &os, minutes(30));
    let waited = start(&mut before, json!({"name": "build"}));
    let since = |waits: &str| waits.split(": ").next().unwrap().to_owned();
    let handed = before
        .room_waits
        .clone()
        .unwrap()
        .leave_to_the_next_server();
    assert_eq!(handed.len(), 1);

    let mut next = session(state.path(), &os, minutes(30));
    next.goes_on_waiting_for_room(&handed[0]);
    assert_eq!(since(&stands(&mut next, "build")), since(&waited));
    frees_memory(&os);
    until("the job to start", || os.starts().len() == 1);
}

#[test]
fn the_server_that_takes_over_finds_by_name_what_a_taken_unit_started_after_a_wait() {
    let state = tempfile::tempdir().unwrap();
    let os = full_machine();
    let targets = [test_takes_a_word().into()];
    takes_a_unit(state.path());
    let mut before = session(state.path(), &os, minutes(30));
    frees_memory(&os);
    let of_the_checkout = start(&mut before, json!({"name": "build"}));
    assert!(of_the_checkout.contains("as job 1."), "{of_the_checkout}");
    has_memory(&os, 0);

    let mut before = session_that_holds_the_unit(state.path(), &os);
    before.job_targets = &targets;
    for asked in [
        json!({"name": "build"}),
        json!({"name": "test", "target": "one"}),
        json!({"name": "test", "target": "two"}),
    ] {
        let waits = start(&mut before, asked);
        assert!(waits.contains(" waits for room since "), "{waits}");
    }
    let waits = before.room_waits.clone().unwrap();
    frees_memory(&os);
    until("the unit's jobs to start", || waits.waiting().is_empty());
    assert_eq!(waits.leave_to_the_next_server(), []);

    let mut next = session_that_holds_the_unit(state.path(), &os);
    next.job_targets = &targets;
    next.remember_started("build", jobs::JobId(1));
    let found = stands(&mut next, "build");
    assert!(
        found.contains("the job build (job ") && !found.contains("(job 1)"),
        "the unit's job comes before the checkout's of that name: {found}"
    );
    let one = stands(&mut next, "test one");
    assert!(one.contains("the job test one (job "), "{one}");
    let both = next
        .job(json!({"name": "test", "wait_seconds": 0}))
        .within_limit();
    assert!(
        both.refused && both.text.contains(r#""test one", "test two""#),
        "{}",
        both.text
    );
    assert_eq!(os.starts().len(), 4, "looking starts nothing again");
}

#[test]
fn sessions_that_wait_for_room_for_one_job_of_the_checkout_start_it_once() {
    let state = tempfile::tempdir().unwrap();
    let os = full_machine();
    let mut servers: Vec<Server<'_>> = (0..4)
        .map(|_| {
            let mut server = session(state.path(), &os, minutes(30));
            if let Served::Owner(owner) = &mut server.session {
                owner.scope.server = lane::OwnerScope::new("/repo".into(), Vec::new(), None).server;
                owner.scope.jobs_of_the_checkout = [String::from("build")].into();
            }
            server
        })
        .collect();
    for server in &mut servers {
        let waits = start(server, json!({"name": "build"}));
        assert!(waits.contains(" waits for room since "), "{waits}");
    }
    frees_memory(&os);
    for server in &mut servers {
        let waits = server.room_waits.clone().unwrap();
        until("each wait to end", || waits.waiting().is_empty());
        let found = stands(server, "build");
        assert!(found.contains("the job build (job 1)"), "{found}");
    }
    assert_eq!(commands(&os), ["build"]);
}

#[test]
fn a_job_that_waits_for_room_is_listed_after_those_that_run_and_a_units_jobs_beside_the_checkouts()
{
    let state = tempfile::tempdir().unwrap();
    let os = full_machine();
    takes_a_unit(state.path());
    let mut server = session_that_holds_the_unit(state.path(), &os);
    start(&mut server, json!({"name": "light"}));
    start(&mut server, json!({"name": "build"}));
    let listed = |server: &mut Server<'_>| server.job(json!({})).within_limit().text;
    let waits = listed(&mut server);
    let lines: Vec<&str> = waits.lines().collect();
    assert!(
        lines.len() == 3
            && lines[1].starts_with("- job 1, light: running for ")
            && lines[2].starts_with("- no id yet, build: waits for room since ")
            && lines[2].contains("it needs 1.0 GiB free"),
        "{waits}"
    );
    frees_memory(&os);
    until("the job to start", || os.starts().len() == 2);
    let waiting = server.room_waits.clone().unwrap();
    until("the wait to end", || waiting.waiting().is_empty());
    let started = listed(&mut server);
    assert!(
        started.contains("\n- job 2, build: running for "),
        "{started}"
    );
}
