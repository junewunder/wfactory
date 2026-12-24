#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::hash::{BuildHasher, RandomState};
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use store::Store;
use uuid::Uuid;

const WRITERS: usize = 16;
const TURNS: usize = 1000;
const HELD_FOR: Duration = Duration::from_micros(200);
const LEFT_FREE_FOR: Duration = Duration::from_micros(50);
const STARVED_WHEN_PASSED_OVER: usize = 350;
const WRITERS_THE_MACHINE_MAY_HOLD_UP: usize = 2;
const HELD_UP_FOR: Duration = Duration::from_secs(1);
const HELD_UP_WITHIN_THE_FIRST_TURNS: u64 = 8;

#[derive(Debug)]
#[expect(dead_code, reason = "a failure shows every field")]
struct Writer {
    held_up_at_turn: Option<u64>,
    turns: u64,
    most_passed_over: usize,
}

fn write_back_to_back(held_up_at_turn: impl Fn(usize) -> Option<u64>) -> Vec<Writer> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    drop(Store::open(&path, Uuid::from_u128(1)).unwrap());
    let barrier = Barrier::new(WRITERS);
    let turns_taken = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let (path, barrier, turns_taken) = (&path, &barrier, &turns_taken);
                let held_up_at_turn = held_up_at_turn(writer);
                scope.spawn(move || {
                    let mut store = Store::open(path, Uuid::from_u128(1)).unwrap();
                    let mut turns = 0;
                    let mut most_passed_over = 0;
                    barrier.wait();
                    while turns_taken.load(Ordering::SeqCst) < TURNS {
                        if held_up_at_turn == Some(turns) {
                            std::thread::sleep(HELD_UP_FOR);
                        }
                        let taken_when_asked = turns_taken.load(Ordering::SeqCst);
                        let change = store.change().unwrap();
                        let taken_before = turns_taken.fetch_add(1, Ordering::SeqCst);
                        most_passed_over = most_passed_over.max(taken_before - taken_when_asked);
                        change
                            .sql()
                            .execute(
                                "INSERT INTO meta (key, value) VALUES (?1, '')",
                                [format!("writer-{writer}-{turns}")],
                            )
                            .unwrap();
                        std::thread::sleep(HELD_FOR);
                        change.commit().unwrap();
                        turns += 1;
                        std::thread::sleep(LEFT_FREE_FOR);
                    }
                    Writer {
                        held_up_at_turn,
                        turns,
                        most_passed_over,
                    }
                })
            })
            .collect();
        writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect()
    })
}

fn assert_none_starved(writers: &[Writer]) {
    let starved = writers
        .iter()
        .filter(|writer| writer.most_passed_over >= STARVED_WHEN_PASSED_OVER)
        .count();
    assert!(
        starved <= WRITERS_THE_MACHINE_MAY_HOLD_UP,
        "{starved} of {WRITERS} writers waited while others took {STARVED_WHEN_PASSED_OVER} turns or more, so the store's wait passes writers over: open every connection with conn.busy_handler(Some(os::retry_while_busy)). {writers:#?}"
    );
}

#[test]
fn many_writers_changing_the_store_back_to_back_are_not_passed_over_again_and_again() {
    assert_none_starved(&write_back_to_back(|_| None));
}

#[test]
fn writers_each_held_up_for_a_second_at_a_random_turn_do_not_read_as_passed_over() {
    let random = RandomState::new();
    let writers =
        write_back_to_back(|writer| Some(random.hash_one(writer) % HELD_UP_WITHIN_THE_FIRST_TURNS));
    assert_none_starved(&writers);
}
