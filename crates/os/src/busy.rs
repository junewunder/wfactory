use std::cell::Cell;
use std::time::{Duration, Instant};

pub const SQLITE_BUSY_FOR: Duration = Duration::from_secs(30);

pub const SQLITE_BUSY_RETRY: Duration = Duration::from_millis(1);

thread_local! {
    static BUSY_SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
    static GIVE_UP_AT: Cell<Option<Instant>> = const { Cell::new(None) };
}

#[expect(
    clippy::disallowed_methods,
    reason = "a busy handler gets only a count of its tries, so the wait it promises is measured here"
)]
fn now() -> Instant {
    Instant::now()
}

struct GiveUpAt {
    before: Option<Instant>,
}

impl Drop for GiveUpAt {
    fn drop(&mut self) {
        GIVE_UP_AT.with(|at| at.set(self.before));
    }
}

pub fn busy_for_at_most<T>(limit: Duration, run: impl FnOnce() -> T) -> T {
    let _restored = GiveUpAt {
        before: GIVE_UP_AT.with(|at| at.replace(now().checked_add(limit))),
    };
    run()
}

pub fn has_waited_long_enough() -> bool {
    GIVE_UP_AT.with(Cell::get).is_some_and(|at| now() >= at)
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
    std::thread::sleep(SQLITE_BUSY_RETRY);
    true
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        BUSY_SINCE, SQLITE_BUSY_FOR, busy_for_at_most, has_waited_long_enough, now,
        retry_while_busy,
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
    fn a_busy_database_is_tried_again_until_the_wait_is_spent_and_a_new_wait_starts_afresh() {
        assert!(retry_while_busy(0));
        assert!(retry_while_busy(1));
        let long_ago = now().checked_sub(SQLITE_BUSY_FOR).unwrap();
        BUSY_SINCE.with(|since| since.set(Some(long_ago)));
        assert!(!retry_while_busy(2));
        assert!(retry_while_busy(0));
    }
}
