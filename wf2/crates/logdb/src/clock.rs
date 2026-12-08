use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub fn wall_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| i64::try_from(since.as_micros()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub fn monotonic() -> Instant {
    Instant::now()
}
