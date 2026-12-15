use std::cell::Cell;
use std::time::{Duration, Instant};

pub const SQLITE_BUSY_FOR: Duration = Duration::from_secs(30);

pub const SQLITE_BUSY_RETRY: Duration = Duration::from_millis(1);

thread_local! {
    static BUSY_SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
}

#[expect(
    clippy::disallowed_methods,
    reason = "a busy handler gets only a count of its tries, so the wait it promises is measured here"
)]
fn now() -> Instant {
    Instant::now()
}

pub fn retry_while_busy(tried: i32) -> bool {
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
    use super::{BUSY_SINCE, SQLITE_BUSY_FOR, now, retry_while_busy};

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
