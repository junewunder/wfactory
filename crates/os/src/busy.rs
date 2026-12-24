use std::cell::Cell;
use std::time::{Duration, Instant};

pub const SQLITE_BUSY_FOR: Duration = Duration::from_secs(30);

pub const SQLITE_BUSY_RETRY: Duration = Duration::from_millis(1);

thread_local! {
    static BUSY_SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
    static WAIT_LEFT: Cell<Option<Duration>> = const { Cell::new(None) };
}

#[expect(
    clippy::disallowed_methods,
    reason = "a busy handler gets only a count of its tries, so the wait it promises is measured here"
)]
fn now() -> Instant {
    Instant::now()
}

struct LeftBefore(Option<Duration>);

impl Drop for LeftBefore {
    fn drop(&mut self) {
        WAIT_LEFT.set(self.0);
    }
}

pub fn busy_for_at_most<T>(limit: Duration, run: impl FnOnce() -> T) -> T {
    let _restored = LeftBefore(WAIT_LEFT.replace(Some(limit)));
    run()
}

pub fn has_waited_long_enough() -> bool {
    WAIT_LEFT.get().is_some_and(|left| left.is_zero())
}

pub fn wait_while_busy(pause: Duration) {
    let began = now();
    std::thread::sleep(pause);
    let waited = now().duration_since(began);
    WAIT_LEFT.set(WAIT_LEFT.get().map(|left| left.saturating_sub(waited)));
}

pub fn retry_while_busy(tried: i32) -> bool {
    if has_waited_long_enough() {
        return false;
    }
    let now = now();
    let since = BUSY_SINCE.with(|since| {
        if tried == 0 || since.get().is_none() {
            since.set(Some(now));
        }
        since.get().unwrap_or(now)
    });
    if now.duration_since(since) >= SQLITE_BUSY_FOR {
        return false;
    }
    wait_while_busy(SQLITE_BUSY_RETRY);
    true
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        BUSY_SINCE, SQLITE_BUSY_FOR, busy_for_at_most, has_waited_long_enough, now,
        retry_while_busy, wait_while_busy,
    };

    #[test]
    fn a_caller_with_a_limit_of_its_own_gives_up_at_it_and_the_next_caller_waits_as_before() {
        busy_for_at_most(Duration::ZERO, || {
            assert!(has_waited_long_enough());
            assert!(!retry_while_busy(0));
        });
        busy_for_at_most(SQLITE_BUSY_FOR, || assert!(retry_while_busy(0)));
        assert!(!has_waited_long_enough());
        assert!(retry_while_busy(0));
    }

    #[test]
    fn only_time_spent_waiting_counts_towards_a_callers_limit() {
        let limit = Duration::from_millis(20);
        busy_for_at_most(limit, || {
            std::thread::sleep(limit);
            assert!(!has_waited_long_enough());
            wait_while_busy(limit);
            assert!(has_waited_long_enough());
        });
    }

    #[test]
    fn a_busy_database_is_tried_again_until_the_wait_is_spent_and_a_new_wait_starts_afresh() {
        assert!(retry_while_busy(0));
        assert!(retry_while_busy(1));
        let long_ago = now().checked_sub(SQLITE_BUSY_FOR).unwrap();
        BUSY_SINCE.with(|since| since.set(Some(long_ago)));
        assert!(!retry_while_busy(2));
        assert!(retry_while_busy(0));
    }
}
