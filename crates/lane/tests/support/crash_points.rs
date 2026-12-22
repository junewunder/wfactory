use std::num::NonZero;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};

static THREADS: LazyLock<usize> = LazyLock::new(|| {
    std::env::var("RUST_TEST_THREADS")
        .ok()
        .and_then(|threads| threads.parse().ok())
        .or_else(|| std::thread::available_parallelism().ok())
        .map_or(1, NonZero::get)
});

static AT_WORK: Mutex<usize> = Mutex::new(0);
static ONE_ENDED: Condvar = Condvar::new();

struct Turn;

impl Turn {
    fn taken() -> Turn {
        let mut at_work = ONE_ENDED
            .wait_while(AT_WORK.lock().unwrap(), |at_work| *at_work >= *THREADS)
            .unwrap();
        *at_work += 1;
        Turn
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *AT_WORK.lock().unwrap() -= 1;
        ONE_ENDED.notify_one();
    }
}

pub fn at_every_point<T: Send>(points: u32, at: impl Fn(u32) -> T + Sync) -> Vec<T> {
    let next = AtomicU32::new(0);
    let some_of_them = || {
        let mut seen = Vec::new();
        loop {
            let point = next.fetch_add(1, Ordering::SeqCst);
            if point >= points {
                return seen;
            }
            let _turn = Turn::taken();
            seen.push((point, at(point)));
        }
    };
    let mut seen: Vec<(u32, T)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..(*THREADS).min(points as usize))
            .map(|_| scope.spawn(some_of_them))
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|panicked| std::panic::resume_unwind(panicked))
            })
            .collect()
    });
    seen.sort_by_key(|(point, _)| *point);
    assert_eq!(seen.len(), points as usize, "a crash point was not visited");
    println!("crash points visited: {points}");
    seen.into_iter().map(|(_, value)| value).collect()
}

pub struct Swept<T> {
    pub crashed: bool,
    pub clock_reads: u32,
    pub found: T,
}

pub fn at_no_point_and_then_every_point<T: Send>(
    run: impl Fn(Option<u32>) -> Swept<T> + Sync,
) -> Vec<T> {
    let whole = run(None);
    assert!(!whole.crashed, "the run told to crash nowhere crashed");
    let points = whole.clock_reads;
    at_every_point(points, |at| {
        let swept = run(Some(at));
        assert!(swept.crashed, "clock read {at} of {points} did not crash");
        swept.found
    })
}
