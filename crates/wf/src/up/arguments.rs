use std::num::NonZeroU32;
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
pub const NO_HOURS: &str = "none";
pub const FACTORYS_QUEUE_CAP: &str = "factory";

pub fn parse_until(text: &str) -> Result<Until, String> {
    if text == NO_STOP_TIME {
        return Ok(Until::Never);
    }
    a_time(text).ok_or_else(|| {
        format!(
            "{text:?} is not a stop time: give a time of day such as 07:30, a date and time such as 2026-12-10T07:30, a length such as 8h, or none"
        )
    })
}

pub fn parse_hours(text: &str) -> Result<tracker::ClaimHours, String> {
    if text == NO_HOURS {
        return Ok(tracker::ClaimHours::AllDay);
    }
    text.parse()
        .map(tracker::ClaimHours::Within)
        .map_err(|why| format!("{why}, or none to claim all day"))
}

pub fn parse_queue_cap(text: &str) -> Result<tracker::NewQueueCap, String> {
    if text == FACTORYS_QUEUE_CAP {
        return Ok(tracker::NewQueueCap::Factorys);
    }
    let number: u32 = text.parse().map_err(|_| {
        format!(
            "{text:?} is not a number of changes: give one such as 14, or {FACTORYS_QUEUE_CAP} for the number the factory sets"
        )
    })?;
    NonZeroU32::new(number)
        .map(tracker::NewQueueCap::Runs)
        .ok_or_else(|| {
            String::from(
                "with 0 no lane could ever claim: to stop lanes claiming until go-on, use hold, and to end the run, use down",
            )
        })
}

pub fn parse_planned_time(text: &str) -> Result<Until, String> {
    a_time(text).ok_or_else(|| {
        format!(
            "{text:?} is not a time to plan a command for: give a time of day such as 02:00, a date and time such as 2026-12-10T02:00, or a length such as 8h"
        )
    })
}

pub fn parse_limit_end(text: &str) -> Result<Until, String> {
    a_time(text).ok_or_else(|| {
        format!(
            "{text:?} does not say until when the limit holds: give a length such as 2h, a time of day such as 18:00, or a date and time such as 2026-12-10T18:00, or leave --until out for a lasting limit"
        )
    })
}

pub fn parse_last_moment(text: &str) -> Result<Until, String> {
    a_time(text).ok_or_else(|| {
        format!(
            "{text:?} is not a last moment: give a time of day such as 07:30, a date and time such as 2026-12-10T07:30, or a length such as 8h, or leave --latest out to wait however long it takes"
        )
    })
}

fn a_time(text: &str) -> Option<Until> {
    if let Ok(instant) = Timestamp::from_str(text) {
        return Some(Until::Exactly(instant));
    }
    if let Ok(on) = DateTime::from_str(text) {
        return Some(Until::On(on));
    }
    if let Ok(at) = Time::from_str(text) {
        return Some(Until::At(at));
    }
    SignedDuration::from_str(text)
        .ok()
        .filter(|after| *after > SignedDuration::ZERO)
        .map(Until::In)
}

impl Until {
    pub fn stop_time(self, now: Timestamp, zone: &TimeZone) -> Result<tracker::StopTime, String> {
        self.moment(now, zone)
            .map(|at| at.map_or(tracker::StopTime::Clear, tracker::StopTime::At))
            .map_err(|error| format!("cannot place the stop time: {error}"))
    }

    pub fn moment(self, now: Timestamp, zone: &TimeZone) -> Result<Option<Timestamp>, jiff::Error> {
        let placed = |on: DateTime| on.to_zoned_datetime(zone.clone()).map(|on| on.timestamp());
        let at = match self {
            Until::Never => return Ok(None),
            Until::Exactly(instant) => instant,
            Until::In(after) => now.checked_add(after)?,
            Until::On(on) => placed(on)?,
            Until::At(at) => {
                let today = now.to_zoned_datetime(zone.clone()).date().to_datetime(at);
                let first = placed(today)?;
                if first > now {
                    first
                } else {
                    placed(today.checked_add(jiff::Span::new().days(1))?)?
                }
            }
        };
        Ok(Some(at))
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

pub fn parse_hold_length(text: &str) -> Result<SignedDuration, String> {
    match SignedDuration::from_str(text) {
        Ok(length) if length > SignedDuration::ZERO => Ok(length),
        _ => Err(format!(
            "{text:?} is not a length to hold for: give one such as 1h, or leave --for out to hold until go-on"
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
