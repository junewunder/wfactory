use jiff::{SignedDuration, Timestamp};
use lane::Clock;

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        crate::now()
    }

    fn awake(&self) -> SignedDuration {
        static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let elapsed = ORIGIN.get_or_init(crate::monotonic).elapsed();
        SignedDuration::try_from(elapsed).unwrap_or(SignedDuration::MAX)
    }

    fn sleep(&self, duration: SignedDuration) {
        std::thread::sleep(duration.unsigned_abs());
    }
}
