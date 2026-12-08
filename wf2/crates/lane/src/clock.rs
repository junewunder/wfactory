use std::sync::{Arc, Mutex, PoisonError};

use jiff::{SignedDuration, Timestamp};

pub trait Clock {
    fn now(&self) -> Timestamp;
    fn sleep(&self, duration: SignedDuration);
}

pub type OnSleep = Arc<dyn Fn(Timestamp) + Send + Sync>;

pub struct VirtualClock {
    now: Mutex<Timestamp>,
    on_sleep: Mutex<Option<OnSleep>>,
}

impl VirtualClock {
    pub fn new(start: Timestamp) -> VirtualClock {
        VirtualClock {
            now: Mutex::new(start),
            on_sleep: Mutex::new(None),
        }
    }

    pub fn advance(&self, by: SignedDuration) {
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
}
