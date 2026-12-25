use std::collections::BTreeSet;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::{Hours, NewsKind};

pub const RINGS_ANYWAY: [NewsKind; 2] = [NewsKind::BranchBroken, NewsKind::RunEnded];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuietHours {
    pub hours: Hours,
    pub ring_anyway: BTreeSet<NewsKind>,
}

impl QuietHours {
    pub fn new(hours: Hours) -> QuietHours {
        QuietHours {
            hours,
            ring_anyway: BTreeSet::from(RINGS_ANYWAY),
        }
    }

    pub fn are_on(&self, now: Timestamp, zone: &TimeZone) -> bool {
        self.hours.closed_until(now, zone).is_none()
    }
}
