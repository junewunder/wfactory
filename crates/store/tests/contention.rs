#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::hash::{BuildHasher, RandomState};
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use store::Store;
use uuid::Uuid;

const WRITERS: usize = 16;
const TURNS: usize = 1500;
const HELD_FOR: Duration = Duration::from_micros(200);
const LEFT_FREE_FOR: Duration = Duration::from_micros(50);
const HELD_UP_FOR: Duration = Duration::from_secs(1);
const PASSED_OVER_WHEN_MISSED: usize = 200;

#[derive(Debug)]
#[expect(dead_code, reason = "a failure shows every field")]
struct Writer {
    held_up_at_turn: usize,
    turns: usize,
    missed_in_longest_wait: usize,
    missed_in_second_longest_wait: usize,
}

impl Writer {
    fn new(held_up_at_turn: usize, mut missed_in_each_wait: Vec<usize>) -> Writer {
        missed_in_each_wait.sort_unstable_by(|a, b| b.cmp(a));
        let missed_in = |wait: usize| missed_in_each_wait.get(wait).copied().unwrap_or(TURNS);
        Writer {
            held_up_at_turn,
            turns: missed_in_each_wait.len(),
            missed_in_longest_wait: missed_in(0),
            missed_in_second_longest_wait: missed_in(1),
        }
    }
}

fn write_back_to_back_each_held_up_once_while_waiting() -> Vec<Writer> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    drop(Store::open(&path, Uuid::from_u128(1)).unwrap());
    let barrier = Barrier::new(WRITERS);
    let turns_taken = AtomicUsize::new(0);
    let random = RandomState::new();
    std::thread::scope(|scope| {
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let (path, barrier, turns_taken) = (&path, &barrier, &turns_taken);
                let any_turn = random.hash_one(writer) % (TURNS / WRITERS) as u64;
                let held_up_at_turn = usize::try_from(any_turn).unwrap();
                scope.spawn(move || {
                    let mut store = Store::open(path, Uuid::from_u128(1)).unwrap();
                    let mut missed_in_each_wait = Vec::new();
                    barrier.wait();
                    while turns_taken.load(Ordering::SeqCst) < TURNS {
                        let turn = missed_in_each_wait.len();
                        let taken_when_asked = turns_taken.load(Ordering::SeqCst);
                        if turn == held_up_at_turn {
                            std::thread::sleep(HELD_UP_FOR);
                        }
                        let change = store.change().unwrap();
                        let taken_before = turns_taken.fetch_add(1, Ordering::SeqCst);
                        missed_in_each_wait.push(taken_before - taken_when_asked);
                        change
                            .sql()
                            .execute(
                                "INSERT INTO meta (key, value) VALUES (?1, '')",
                                [format!("writer-{writer}-{turn}")],
                            )
                            .unwrap();
                        std::thread::sleep(HELD_FOR);
                        change.commit().unwrap();
                        std::thread::sleep(LEFT_FREE_FOR);
                    }
                    Writer::new(held_up_at_turn, missed_in_each_wait)
                })
            })
            .collect();
        writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect()
    })
}

#[test]
fn writers_each_held_up_for_a_second_while_waiting_are_not_passed_over_again_and_again() {
    let writers = write_back_to_back_each_held_up_once_while_waiting();
    let missed_beyond_one_hold_up = writers
        .iter()
        .map(|writer| writer.missed_in_second_longest_wait)
        .sum::<usize>()
        / WRITERS;
    assert!(
        missed_beyond_one_hold_up < PASSED_OVER_WHEN_MISSED,
        "a hold-up explains each writer's longest wait, but in the second longest the {WRITERS} writers still missed {missed_beyond_one_hold_up} turns on average, and {PASSED_OVER_WHEN_MISSED} is too many, so the store's wait passes writers over: open every connection with conn.busy_handler(Some(os::retry_while_busy)). {writers:#?}"
    );
}
