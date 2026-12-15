use std::time::Duration;

pub const SQLITE_BUSY_FOR: Duration = Duration::from_secs(30);

pub const SQLITE_BUSY_RETRY: Duration = Duration::from_millis(1);

pub fn retry_while_busy(tried: i32) -> bool {
    let waited = SQLITE_BUSY_RETRY.saturating_mul(u32::try_from(tried).unwrap_or(u32::MAX));
    if waited >= SQLITE_BUSY_FOR {
        return false;
    }
    std::thread::sleep(SQLITE_BUSY_RETRY);
    true
}

#[cfg(test)]
mod tests {
    use super::{SQLITE_BUSY_FOR, SQLITE_BUSY_RETRY, retry_while_busy};

    #[test]
    fn a_busy_database_is_tried_again_until_the_wait_is_spent() {
        let tries =
            i32::try_from(SQLITE_BUSY_FOR.as_millis() / SQLITE_BUSY_RETRY.as_millis()).unwrap();
        assert!(retry_while_busy(0));
        assert!(retry_while_busy(tries - 1));
        assert!(!retry_while_busy(tries));
    }
}
