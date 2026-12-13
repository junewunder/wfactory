#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use store::Store;
use tracker::{LANDER_SEAT, SCOPE_SEATS_FROM, SHARED_SCOPE, ScopeSeats};
use uuid::Uuid;

#[test]
fn a_scope_is_given_a_seat_on_first_ask_and_keeps_it_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let mut store = Store::open(&path, Uuid::from_u128(1)).unwrap();
    let mut seats = ScopeSeats::new(&mut store);
    assert_eq!(seats.assigned().unwrap(), []);
    assert_eq!(seats.seat_of("zelda").unwrap(), SCOPE_SEATS_FROM);
    assert_eq!(seats.seat_of("link").unwrap(), SCOPE_SEATS_FROM + 1);
    assert_eq!(seats.seat_of("zelda").unwrap(), SCOPE_SEATS_FROM);
    drop(store);
    let mut store = Store::open(&path, Uuid::from_u128(1)).unwrap();
    let mut seats = ScopeSeats::new(&mut store);
    assert_eq!(seats.seat_of("link").unwrap(), SCOPE_SEATS_FROM + 1);
    assert_eq!(seats.seat_of("ganon").unwrap(), SCOPE_SEATS_FROM + 2);
    assert_eq!(
        seats.assigned().unwrap(),
        [
            (String::from("zelda"), SCOPE_SEATS_FROM),
            (String::from("link"), SCOPE_SEATS_FROM + 1),
            (String::from("ganon"), SCOPE_SEATS_FROM + 2),
        ]
    );
    assert_eq!(
        seats.scope_of(SCOPE_SEATS_FROM + 1).unwrap().as_deref(),
        Some("link")
    );
    assert_eq!(seats.scope_of(SCOPE_SEATS_FROM + 3).unwrap(), None);
    assert_eq!(seats.scope_of(1).unwrap(), None);
}

#[test]
fn the_shared_scope_sits_in_the_landers_seat_and_is_never_given_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    let mut seats = ScopeSeats::new(&mut store);
    assert_eq!(seats.seat_of(SHARED_SCOPE).unwrap(), LANDER_SEAT);
    assert_eq!(
        seats.scope_of(LANDER_SEAT).unwrap().as_deref(),
        Some(SHARED_SCOPE)
    );
    assert_eq!(seats.assigned().unwrap(), []);
    assert_eq!(seats.seat_of("zelda").unwrap(), SCOPE_SEATS_FROM);
}
