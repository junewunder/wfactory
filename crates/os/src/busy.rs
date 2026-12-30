use std::cell::Cell;
use std::time::{Duration, Instant};

pub const SQLITE_BUSY_FOR: Duration = Duration::from_secs(30);

pub const SQLITE_BUSY_RETRY: Duration = Duration::from_millis(1);

thread_local! {
    static BUSY_SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
    static MAY_WAIT: Cell<MayWait> = const { Cell::new(MayWait { left: None, until: None }) };
}

#[derive(Clone, Copy)]
struct MayWait {
    left: Option<Duration>,
    until: Option<Instant>,
}

#[expect(
    clippy::disallowed_methods,
    reason = "a busy handler gets only a count of its tries, so the wait it promises is measured here"
)]
fn now() -> Instant {
    Instant::now()
}

struct AsBefore(MayWait);

impl Drop for AsBefore {
    fn drop(&mut self) {
        MAY_WAIT.set(self.0);
    }
}

fn waiting_within<T>(may_wait: MayWait, run: impl FnOnce() -> T) -> T {
    let _restored = AsBefore(MAY_WAIT.replace(may_wait));
    run()
}

pub fn busy_for_at_most<T>(limit: Duration, run: impl FnOnce() -> T) -> T {
    let left = Some(limit);
    waiting_within(
        MayWait {
            left,
            ..MAY_WAIT.get()
        },
        run,
    )
}

pub fn busy_until<T>(until: Instant, run: impl FnOnce() -> T) -> T {
    let around = MAY_WAIT.get();
    let until = Some(around.until.map_or(until, |around| around.min(until)));
    waiting_within(MayWait { until, ..around }, run)
}

pub fn has_waited_long_enough() -> bool {
    let MayWait { left, until } = MAY_WAIT.get();
    left.is_some_and(|left| left.is_zero()) || until.is_some_and(|until| now() >= until)
}

pub fn wait_while_busy(pause: Duration) {
    let began = now();
    std::thread::sleep(pause);
    let waited = now().duration_since(began);
    let may_wait = MAY_WAIT.get();
    let left = may_wait.left.map(|left| left.saturating_sub(waited));
    MAY_WAIT.set(MayWait { left, ..may_wait });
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
        BUSY_SINCE, SQLITE_BUSY_FOR, busy_for_at_most, busy_until, has_waited_long_enough, now,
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
    fn a_caller_that_must_answer_by_a_time_waits_until_then_whatever_a_wait_inside_it_may_take() {
        let later = now() + SQLITE_BUSY_FOR;
        busy_until(later, || {
            assert!(retry_while_busy(0));
            busy_until(now(), || assert!(!retry_while_busy(0)));
            assert!(retry_while_busy(0));
        });
        busy_until(now(), || {
            busy_until(later, || assert!(has_waited_long_enough()));
            busy_for_at_most(SQLITE_BUSY_FOR, || assert!(!retry_while_busy(0)));
        });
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
