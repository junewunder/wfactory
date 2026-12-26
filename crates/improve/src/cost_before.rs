use std::cell::RefCell;
use std::collections::BTreeMap;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use mining::Past;

pub const LOOKS_BACK: SignedDuration = SignedDuration::from_hours(28 * 24);

type Lost = BTreeMap<String, SignedDuration>;

pub struct CostBefore<'a> {
    past_since: Box<dyn Fn(Timestamp) -> anyhow::Result<Past> + 'a>,
    lost_since: RefCell<BTreeMap<Timestamp, Lost>>,
}

impl<'a> CostBefore<'a> {
    pub fn new(past_since: impl Fn(Timestamp) -> anyhow::Result<Past> + 'a) -> CostBefore<'a> {
        CostBefore {
            past_since: Box::new(past_since),
            lost_since: RefCell::default(),
        }
    }

    pub fn lost_here_by(&self, id: &str, day: Date) -> anyhow::Result<SignedDuration> {
        let ended = TimeZone::UTC.to_timestamp(day.tomorrow()?.at(0, 0, 0, 0))?;
        let by_then_and_after = self.lost_since(id, ended.checked_sub(LOOKS_BACK)?)?;
        if by_then_and_after.is_zero() {
            return Ok(by_then_and_after);
        }
        let after = self.lost_since(id, ended)?;
        Ok(by_then_and_after
            .saturating_sub(after)
            .max(SignedDuration::ZERO))
    }

    fn lost_since(&self, id: &str, since: Timestamp) -> anyhow::Result<SignedDuration> {
        let known = self.lost_since.borrow().contains_key(&since);
        if !known {
            let past = (self.past_since)(since)?;
            let lost = past
                .costliest_first()?
                .iter()
                .map(|pattern| (pattern.id(), pattern.cost.lost()))
                .collect();
            self.lost_since.borrow_mut().insert(since, lost);
        }
        let read = self.lost_since.borrow();
        let lost = read.get(&since).and_then(|lost| lost.get(id));
        Ok(lost.copied().unwrap_or_default())
    }
}
