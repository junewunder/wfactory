use std::sync::{Arc, Mutex, PoisonError};

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

pub trait Clock {
    fn now(&self) -> Timestamp;
    fn awake(&self) -> SignedDuration;
    fn sleep(&self, duration: SignedDuration);

    fn is_called_off(&self) -> bool {
        false
    }

    fn zone(&self) -> TimeZone {
        TimeZone::system()
    }
}

impl<C: Clock + ?Sized> Clock for Arc<C> {
    fn now(&self) -> Timestamp {
        (**self).now()
    }

    fn awake(&self) -> SignedDuration {
        (**self).awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        (**self).sleep(duration);
    }

    fn is_called_off(&self) -> bool {
        (**self).is_called_off()
    }

    fn zone(&self) -> TimeZone {
        (**self).zone()
    }
}

#[derive(Clone)]
pub struct SharedClock(Arc<dyn Clock + Send + Sync>);

impl SharedClock {
    pub fn new(clock: impl Clock + Send + Sync + 'static) -> SharedClock {
        SharedClock(Arc::new(clock))
    }
}

impl PartialEq for SharedClock {
    fn eq(&self, other: &SharedClock) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SharedClock {}

impl std::ops::Deref for SharedClock {
    type Target = dyn Clock + Send + Sync;

    fn deref(&self) -> &Self::Target {
        &*self.0
    }
}

impl std::fmt::Debug for SharedClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SharedClock").field(&self.now()).finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopwatch {
    before: SignedDuration,
    from: SignedDuration,
}

impl Stopwatch {
    pub fn start(clock: &dyn Clock) -> Stopwatch {
        Stopwatch {
            before: SignedDuration::ZERO,
            from: clock.awake(),
        }
    }

    pub fn since(clock: &dyn Clock, at: Timestamp) -> Stopwatch {
        Stopwatch {
            before: clock.now().duration_since(at).max(SignedDuration::ZERO),
            from: clock.awake(),
        }
    }

    pub fn of_a_job(clock: &dyn Clock, os: &dyn os::Os, job: &jobs::Job) -> Stopwatch {
        Stopwatch {
            before: job.ran_so_far(os, clock.now()),
            from: clock.awake(),
        }
    }

    pub fn elapsed(&self, clock: &dyn Clock) -> SignedDuration {
        self.before
            .saturating_add(clock.awake().saturating_sub(self.from))
    }
}

pub type OnSleep = Arc<dyn Fn(Timestamp) + Send + Sync>;

#[derive(Clone)]
pub struct SavedClock {
    now: Timestamp,
    awake: SignedDuration,
    on_sleep: Option<OnSleep>,
}

pub struct VirtualClock {
    now: Mutex<Timestamp>,
    awake: Mutex<SignedDuration>,
    on_sleep: Mutex<Option<OnSleep>>,
    zone: TimeZone,
}

impl VirtualClock {
    pub fn new(start: Timestamp) -> VirtualClock {
        VirtualClock {
            now: Mutex::new(start),
            awake: Mutex::new(SignedDuration::ZERO),
            on_sleep: Mutex::new(None),
            zone: TimeZone::UTC,
        }
    }

    pub fn in_zone(self, zone: TimeZone) -> VirtualClock {
        VirtualClock { zone, ..self }
    }

    pub fn saved(&self) -> SavedClock {
        SavedClock {
            now: self.now(),
            awake: self.awake(),
            on_sleep: self
                .on_sleep
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
    }

    pub fn put_back(&self, saved: &SavedClock) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = saved.now;
        *self.awake.lock().unwrap_or_else(PoisonError::into_inner) = saved.awake;
        self.on_sleep
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&saved.on_sleep);
    }

    pub fn advance(&self, by: SignedDuration) {
        self.suspend(by);
        let mut awake = self.awake.lock().unwrap_or_else(PoisonError::into_inner);
        *awake = awake.saturating_add(by);
    }

    pub fn suspend(&self, by: SignedDuration) {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(later) = now.checked_add(by) {
            *now = later;
        }
    }

    pub fn on_sleep(&self, after: impl Fn(Timestamp) + Send + Sync + 'static) {
        *self.on_sleep.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(after));
    }

    pub fn clear_on_sleep(&self) {
        *self.on_sleep.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl Clock for VirtualClock {
    fn now(&self) -> Timestamp {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn awake(&self) -> SignedDuration {
        *self.awake.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sleep(&self, duration: SignedDuration) {
        self.advance(duration);
        let after = self
            .on_sleep
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(after) = after {
            after(self.now());
        }
    }

    fn zone(&self) -> TimeZone {
        self.zone.clone()
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use super::{Clock, Stopwatch, VirtualClock};

    #[test]
    fn a_stopwatch_counts_awake_time_and_skips_a_suspend() {
        let clock = VirtualClock::new(Timestamp::UNIX_EPOCH);
        let watch = Stopwatch::start(&clock);
        clock.advance(SignedDuration::from_mins(4));
        clock.suspend(SignedDuration::from_hours(1));
        clock.advance(SignedDuration::from_mins(3));
        assert_eq!(watch.elapsed(&clock), SignedDuration::from_mins(7));
        assert_eq!(
            clock.now().duration_since(Timestamp::UNIX_EPOCH),
            SignedDuration::from_mins(67)
        );
    }

    #[test]
    fn a_stopwatch_since_an_earlier_time_counts_the_wall_time_before_it_was_started() {
        let clock = VirtualClock::new(Timestamp::UNIX_EPOCH);
        clock.advance(SignedDuration::from_mins(5));
        let watch = Stopwatch::since(&clock, Timestamp::UNIX_EPOCH);
        clock.suspend(SignedDuration::from_hours(1));
        clock.advance(SignedDuration::from_mins(1));
        assert_eq!(watch.elapsed(&clock), SignedDuration::from_mins(6));
    }
}
