use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[expect(
    clippy::disallowed_methods,
    reason = "a log row's timestamp is read when the row is made, not passed in"
)]
pub fn wall_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| i64::try_from(since.as_micros()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[expect(
    clippy::disallowed_methods,
    reason = "a span's busy and idle time is measured on the monotonic clock as it runs"
)]
pub fn monotonic() -> Instant {
    Instant::now()
}
