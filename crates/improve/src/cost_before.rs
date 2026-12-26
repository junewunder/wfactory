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
    lost_by_day: RefCell<BTreeMap<Date, Lost>>,
}

impl<'a> CostBefore<'a> {
    pub fn new(past_since: impl Fn(Timestamp) -> anyhow::Result<Past> + 'a) -> CostBefore<'a> {
        CostBefore {
            past_since: Box::new(past_since),
            lost_by_day: RefCell::default(),
        }
    }

    pub fn never_read() -> CostBefore<'a> {
        CostBefore::new(|_| {
            anyhow::bail!("what an accepted improvement cost before does not decide its verdict")
        })
    }

    pub fn lost_here_by(&self, id: &str, day: Date) -> anyhow::Result<SignedDuration> {
        let known = self.lost_by_day.borrow().contains_key(&day);
        if !known {
            let ended = TimeZone::UTC.to_timestamp(day.tomorrow()?.at(0, 0, 0, 0))?;
            let past = (self.past_since)(ended.checked_sub(LOOKS_BACK)?)?;
            let lost = past.lost_before(ended)?;
            self.lost_by_day.borrow_mut().insert(day, lost);
        }
        let read = self.lost_by_day.borrow();
        let lost = read.get(&day).and_then(|lost| lost.get(id));
        Ok(lost.copied().unwrap_or_default())
    }
}
