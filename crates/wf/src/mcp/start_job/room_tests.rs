use std::path::Path;
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use lane::Run;
use os::Memory;
use serde_json::{Value, json};
use test_services::{Scripted, until};

use super::super::for_tests::{every_job_runs, job, owner_session, serving};
use super::super::{JobTarget, Served, Server};
use crate::room_waits::RoomWaits;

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

fn session<'a>(state: &Path, os: &'a Arc<Scripted>, time_limit: SignedDuration) -> Server<'a> {
    let mut session = owner_session(false);
    if let Served::Owner(owner) = &mut session {
        let heavy = |name: &str| Run {
            name: String::from(name),
            command: vec![String::from(name)],
            time_limit,
            memory_needed: Some(1 << 30),
            ..job()
        };
        let light = Run {
            name: String::from("light"),
            command: vec![String::from("light")],
            time_limit: SignedDuration::from_mins(30),
            ..job()
        };
        owner.scope.may_start = vec![heavy("build"), heavy("test"), light];
    }
    let mut server = serving(session, state, os);
    let (state, opened) = (state.to_path_buf(), os.clone());
    server.room_waits = Some(RoomWaits::in_threads_that_open(move || {
        let store = crate::commands::open_store(&state, Timestamp::UNIX_EPOCH)?;
        Ok((store, opened.clone()))
    }));
    server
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
fn jobs_of_one_name_on_two_targets_wait_apart_and_both_start() {
    let state = tempfile::tempdir().unwrap();
    let os = full_machine();
    let targets = [JobTarget {
        job: String::from("test"),
        description: String::from("a word"),
        args: |_, target| Ok(vec![target.to_owned()]),
    }];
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
