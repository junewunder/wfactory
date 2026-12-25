use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::READINGS_APART;
use crate::run::{call_began, call_ended};

#[derive(Debug, Clone, Copy)]
pub(crate) struct BothClocks {
    pub(crate) wall: Timestamp,
    pub(crate) awake: Instant,
}

impl BothClocks {
    pub(crate) fn now() -> BothClocks {
        BothClocks {
            wall: call_ended(),
            awake: call_began(),
        }
    }

    pub(crate) fn asleep_since(self, began: BothClocks) -> Duration {
        let by_the_wall = self.wall.duration_since(began.wall);
        let awake = self.awake.saturating_duration_since(began.awake);
        let awake = SignedDuration::try_from(awake).unwrap_or(SignedDuration::MAX);
        let asleep = by_the_wall.saturating_sub(awake).as_secs();
        Duration::from_secs(u64::try_from(asleep).unwrap_or(0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Asleep {
    pub(crate) so_far: Duration,
    pub(crate) looked_at: Timestamp,
}

impl Asleep {
    pub(crate) fn between(began: BothClocks, now: BothClocks) -> Asleep {
        Asleep {
            so_far: now.asleep_since(began),
            looked_at: now.wall,
        }
    }

    pub(crate) fn with_a_sleep_its_supervisor_has_not_seen_yet(&self, now: Timestamp) -> Duration {
        let since_its_look = now.duration_since(self.looked_at);
        if since_its_look <= READINGS_APART {
            return self.so_far;
        }
        self.so_far
            .saturating_add(since_its_look.try_into().unwrap_or(Duration::ZERO))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use jiff::SignedDuration;

    use super::{Asleep, BothClocks};

    pub(crate) const MINUTE: Duration = Duration::from_secs(60);
    pub(crate) const HOUR: Duration = Duration::from_secs(60 * 60);

    impl BothClocks {
        pub(crate) fn after_running(self, awake: Duration) -> BothClocks {
            BothClocks {
                wall: self.wall + awake,
                awake: self.awake + awake,
            }
        }

        pub(crate) fn after_sleeping(self, asleep: Duration) -> BothClocks {
            BothClocks {
                wall: self.wall + asleep,
                ..self
            }
        }

        pub(crate) fn set_back(self, by: Duration) -> BothClocks {
            BothClocks {
                wall: self.wall - by,
                ..self
            }
        }
    }

    #[test]
    fn the_time_asleep_is_what_the_wall_clock_ran_more_than_the_other_and_never_below_none() {
        let began = BothClocks::now();
        let ran = began.after_running(4 * MINUTE);
        assert_eq!(ran.asleep_since(began), Duration::ZERO);
        let slept = ran.after_sleeping(8 * HOUR).after_running(4 * MINUTE);
        assert_eq!(slept.asleep_since(began), 8 * HOUR);
        let set_back = ran.set_back(HOUR).after_running(4 * MINUTE);
        assert_eq!(set_back.asleep_since(began), Duration::ZERO);
    }

    #[test]
    fn a_reader_that_wakes_before_the_supervisor_counts_the_sleep_it_has_not_recorded() {
        let began = BothClocks::now();
        let looked = began.after_sleeping(HOUR).after_running(MINUTE);
        let asleep = Asleep::between(began, looked);
        let read = |now: BothClocks| asleep.with_a_sleep_its_supervisor_has_not_seen_yet(now.wall);
        assert_eq!(read(looked.after_running(Duration::from_secs(2))), HOUR);
        assert_eq!(read(looked.after_sleeping(8 * HOUR)), 9 * HOUR);
        assert_eq!(read(looked.set_back(HOUR)), HOUR);
        assert_eq!(asleep.looked_at, looked.wall);
        assert!(looked.wall.duration_since(began.wall) > SignedDuration::from_hours(1));
    }
}
