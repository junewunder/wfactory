use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Serialize;
use tracker::{Attended, Attends};

use crate::output::Render;

#[derive(Debug, Serialize)]
pub struct AttendedLine {
    #[serde(flatten)]
    pub attended: Attended,
    pub unattended_since: Option<Timestamp>,
}

impl AttendedLine {
    pub(super) fn at(attended: Attended, now: Timestamp) -> AttendedLine {
        AttendedLine {
            unattended_since: attended.unattended_since(now),
            attended,
        }
    }
}

fn minute(at: Timestamp, now: Timestamp) -> String {
    let zone = TimeZone::system();
    let at = at.to_zoned_datetime(zone.clone());
    let format = if at.date() == now.to_zoned_datetime(zone).date() {
        "%H:%M"
    } else {
        "%Y-%m-%d %H:%M"
    };
    at.strftime(format).to_string()
}

fn says(attended: &Attended, now: Timestamp) -> String {
    match attended.waiting_until {
        Some(until) => format!(
            "attended by {}, waiting for news until {}",
            attended.by,
            minute(until, now)
        ),
        None => format!(
            "attended by {} since {}, with no wait for news yet",
            attended.by,
            minute(attended.attended_at, now)
        ),
    }
}

pub(super) fn line(line: Option<&AttendedLine>, now: Timestamp) -> String {
    let Some(line) = line else {
        return String::from("no overseer has attended this run");
    };
    match line.unattended_since {
        Some(since) => format!(
            "unattended since {}; {} was the last to attend it",
            minute(since, now),
            line.attended.by
        ),
        None => says(&line.attended, now),
    }
}

#[derive(Debug, Serialize)]
pub struct AttendsShown(pub Attends);

impl Render for AttendsShown {
    fn human(&self) -> String {
        let Attends { run, now, before } = &self.0;
        let before = match before {
            None => String::from("nobody attended it before"),
            Some(before) => format!("before: {}", says(before, now.attended_at)),
        };
        format!("{} attends run {run}; {before}\n", now.by)
    }
}
