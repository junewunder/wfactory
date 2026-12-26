#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use lane::{
    A_PERSON_ANSWERS_WITHIN, OwnerScope, PersonCommandEnd, PersonCommandStands, person_command,
    person_command_ended, person_said_no, person_said_yes,
};
use store::Store;

const ASKED_AT: Timestamp = Timestamp::UNIX_EPOCH;

fn session(name: &str) -> OwnerScope {
    OwnerScope::new(PathBuf::from("/repo"), Vec::new(), Some(name.to_owned()))
}

fn opened() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
    (dir, store)
}

fn asks(store: &mut Store, scope: &OwnerScope) -> i64 {
    scope
        .ask_a_person_to_run(store, ("login", "It signs in"), ASKED_AT)
        .unwrap()
        .id
}

#[test]
fn a_request_nobody_answers_expires_and_a_yes_that_comes_later_runs_nothing() {
    let (_dir, mut store) = opened();
    let scope = session("one");
    let request = asks(&mut store, &scope);
    let expires = ASKED_AT + A_PERSON_ANSWERS_WITHIN;
    let just_before = expires - SignedDuration::from_millis(1);
    let waiting = person_command(&mut store, request, just_before).unwrap();
    assert_eq!(
        waiting.stands,
        PersonCommandStands::Asked { until: expires }
    );
    let late = person_said_yes(&mut store, request, std::process::id(), expires).unwrap_err();
    assert!(late.to_string().contains("nobody answered it"), "{late}");
    assert_eq!(
        person_command(&mut store, request, expires).unwrap().stands,
        PersonCommandStands::Expired
    );
    assert_ne!(asks(&mut store, &scope), request);
}

#[test]
fn a_second_yes_or_a_no_after_the_yes_is_refused_and_the_end_says_how_long_it_took() {
    let (_dir, mut store) = opened();
    let request = asks(&mut store, &session("one"));
    let me = std::process::id();
    person_said_yes(&mut store, request, me, ASKED_AT).unwrap();
    person_said_yes(&mut store, request, me, ASKED_AT).unwrap_err();
    person_said_no(&mut store, request, ASKED_AT).unwrap_err();
    let took = SignedDuration::from_secs(7);
    let exited = PersonCommandEnd::Exited(3);
    let ended = person_command_ended(&mut store, request, &exited, ASKED_AT + took).unwrap();
    assert_eq!(ended.stands, PersonCommandStands::Exited { code: 3, took });
}

#[test]
fn a_session_cannot_take_back_what_another_asked() {
    let (_dir, mut store) = opened();
    let request = asks(&mut store, &session("one"));
    let refused = session("two")
        .withdraw_from_a_person(&mut store, request, ASKED_AT)
        .unwrap_err();
    assert!(refused.to_string().contains("has no request"), "{refused}");
    let taken_back = session("one")
        .withdraw_from_a_person(&mut store, request, ASKED_AT)
        .unwrap();
    assert_eq!(taken_back.stands, PersonCommandStands::Withdrawn);
}
