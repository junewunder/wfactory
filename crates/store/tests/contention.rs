#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Barrier;
use std::time::{Duration, Instant};

use store::Store;
use uuid::Uuid;

const WRITERS: usize = 16;
const BUSY_FOR: Duration = Duration::from_secs(7);
const HELD_FOR: Duration = Duration::from_millis(2);
const SQLITES_OWN_WAIT_GAVE_UP_AFTER: Duration = Duration::from_secs(5);

#[expect(
    clippy::disallowed_methods,
    reason = "the test measures how long real writers wait for the real lock"
)]
fn clock() -> Instant {
    Instant::now()
}

#[test]
fn many_writers_changing_the_store_back_to_back_each_get_a_turn_well_within_the_wait() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    drop(Store::open(&path, Uuid::from_u128(1)).unwrap());
    let barrier = Barrier::new(WRITERS);
    let waits: Vec<Result<Duration, String>> = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let (path, barrier) = (&path, &barrier);
                scope.spawn(move || {
                    let mut store = Store::open(path, Uuid::from_u128(1)).unwrap();
                    barrier.wait();
                    let until = clock() + BUSY_FOR;
                    let mut longest = Duration::ZERO;
                    let mut turn = 0;
                    while clock() < until {
                        let asked = clock();
                        let change = store.change().map_err(|error| {
                            format!("writer {writer} after {:?}: {error}", asked.elapsed())
                        })?;
                        longest = longest.max(asked.elapsed());
                        change
                            .sql()
                            .execute(
                                "INSERT INTO meta (key, value) VALUES (?1, '')",
                                [format!("writer-{writer}-{turn}")],
                            )
                            .unwrap();
                        std::thread::sleep(HELD_FOR);
                        change.commit().unwrap();
                        turn += 1;
                    }
                    Ok(longest)
                })
            })
            .collect();
        writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect()
    });
    assert!(waits.iter().all(Result::is_ok), "{waits:#?}");
    assert!(
        waits
            .iter()
            .flatten()
            .all(|longest| *longest < SQLITES_OWN_WAIT_GAVE_UP_AFTER),
        "{waits:#?}"
    );
}
