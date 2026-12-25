use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::Tracker;

use crate::{Clock, Error, Stopwatch};

const COUNTED_EVERY: SignedDuration = SignedDuration::from_secs(30);

#[derive(Debug, Default)]
pub(crate) struct QuestionDefaults {
    pub(crate) shortest: Option<SignedDuration>,
    uncounted: Option<Stopwatch>,
}

impl QuestionDefaults {
    pub(crate) fn stop_counting(&mut self) {
        self.uncounted = None;
    }

    pub(crate) fn count(
        &mut self,
        store: &mut Store,
        clock: &dyn Clock,
        now: Timestamp,
    ) -> Result<(), Error> {
        let mut tracker = Tracker::new(store);
        tracker.hold_defaults_to(self.shortest)?;
        let Some(uncounted) = self.uncounted else {
            self.uncounted = Some(Stopwatch::start(clock));
            return Ok(());
        };
        let next = Stopwatch::start(clock);
        let waited = uncounted.elapsed(clock);
        match tracker.time_left_before_a_default()? {
            Some(left) if waited < COUNTED_EVERY && waited < left => return Ok(()),
            Some(_) => {
                tracker.count_towards_defaults(waited, now)?;
            }
            None => {}
        }
        self.uncounted = Some(next);
        Ok(())
    }
}
