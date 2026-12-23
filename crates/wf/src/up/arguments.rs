use std::str::FromStr;

use jiff::civil::{DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Until {
    In(SignedDuration),
    At(Time),
    On(DateTime),
    Exactly(Timestamp),
    Never,
}

pub const NO_STOP_TIME: &str = "none";

pub fn parse_until(text: &str) -> Result<Until, String> {
    if text == NO_STOP_TIME {
        return Ok(Until::Never);
    }
    if let Ok(instant) = Timestamp::from_str(text) {
        return Ok(Until::Exactly(instant));
    }
    if let Ok(on) = DateTime::from_str(text) {
        return Ok(Until::On(on));
    }
    if let Ok(at) = Time::from_str(text) {
        return Ok(Until::At(at));
    }
    match SignedDuration::from_str(text) {
        Ok(after) if after > SignedDuration::ZERO => Ok(Until::In(after)),
        _ => Err(format!(
            "{text:?} is not a stop time: give a time of day such as 07:30, a date and time such as 2026-12-10T07:30, a length such as 8h, or none"
        )),
    }
}

impl Until {
    pub fn stop_time(self, now: Timestamp, zone: &TimeZone) -> Result<tracker::StopTime, String> {
        let wrong = |error: jiff::Error| format!("cannot place the stop time: {error}");
        let at = match self {
            Until::Never => return Ok(tracker::StopTime::Clear),
            Until::Exactly(instant) => Ok(instant),
            Until::In(after) => now.checked_add(after).map_err(wrong),
            Until::On(on) => Ok(on
                .to_zoned_datetime(zone.clone())
                .map_err(wrong)?
                .timestamp()),
            Until::At(at) => {
                let today = now.to_zoned_datetime(zone.clone()).date().to_datetime(at);
                let first = today
                    .to_zoned_datetime(zone.clone())
                    .map_err(wrong)?
                    .timestamp();
                if first > now {
                    return Ok(tracker::StopTime::At(first));
                }
                let tomorrow = today
                    .checked_add(jiff::Span::new().days(1))
                    .map_err(wrong)?;
                Ok(tomorrow
                    .to_zoned_datetime(zone.clone())
                    .map_err(wrong)?
                    .timestamp())
            }
        };
        at.map(tracker::StopTime::At)
    }
}

pub fn only(labels: &[String]) -> Result<tracker::Only, String> {
    match labels {
        [] => Ok(tracker::Only::Keep),
        [every] if every == tracker::EVERY_LABEL => Ok(tracker::Only::Every),
        _ if labels.iter().any(|label| label == tracker::EVERY_LABEL) => Err(format!(
            "--only {} takes units with any labels, so give it alone, not beside --only {}",
            tracker::EVERY_LABEL,
            labels
                .iter()
                .filter(|label| *label != tracker::EVERY_LABEL)
                .cloned()
                .collect::<Vec<_>>()
                .join(" --only ")
        )),
        _ => Ok(tracker::Only::Labels(labels.to_vec())),
    }
}

pub fn parse_grace(text: &str) -> Result<SignedDuration, String> {
    match SignedDuration::from_str(text) {
        Ok(grace) if grace >= SignedDuration::ZERO => Ok(grace),
        _ => Err(format!(
            "{text:?} is not a grace period: give a length such as 20m, or 0s for none"
        )),
    }
}

pub fn parse_when_quiet(text: &str) -> Result<SignedDuration, String> {
    match SignedDuration::from_str(text) {
        Ok(limit) if limit > SignedDuration::ZERO => Ok(limit),
        _ => Err(format!(
            "{text:?} is not a time to wait: give how long up may wait for a quiet moment, such as 2h"
        )),
    }
}
