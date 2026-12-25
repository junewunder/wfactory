use std::str::FromStr;

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{Span, Timestamp};
use serde::{Serialize, Serializer};

const SHOWN_AS: &str = "%H:%M";
const DAYS_TO_THE_NEXT_OPENING: i64 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hours {
    start: Time,
    end: Time,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ClaimHours {
    #[default]
    Keep,
    Within(Hours),
    AllDay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closed {
    pub from: Timestamp,
    pub until: Timestamp,
}

fn a_minute(text: &str) -> Option<Time> {
    let time = Time::from_str(text).ok()?;
    (time.strftime(SHOWN_AS).to_string() == text).then_some(time)
}

impl FromStr for Hours {
    type Err = String;

    fn from_str(text: &str) -> Result<Hours, String> {
        let (start, end) = text
            .split_once('-')
            .and_then(|(start, end)| Some((a_minute(start)?, a_minute(end)?)))
            .ok_or_else(|| {
                format!(
                    "{text:?} is not hours of the day: give when they begin and end, such as 22:00-08:00"
                )
            })?;
        if start == end {
            return Err(format!(
                "{text:?} begins and ends at the same time: give two times, such as 22:00-08:00"
            ));
        }
        Ok(Hours { start, end })
    }
}

impl std::fmt::Display for Hours {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}-{}",
            self.start.strftime(SHOWN_AS),
            self.end.strftime(SHOWN_AS)
        )
    }
}

impl Serialize for Hours {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl Hours {
    pub fn closed(self, now: Timestamp, zone: &TimeZone, days: i64) -> Vec<Closed> {
        let today = now.to_zoned_datetime(zone.clone()).date();
        let mut from = now;
        let mut closed = Vec::new();
        for (opens, closes) in (-1..=days).filter_map(|day| self.begun_on(today, day, zone)) {
            if closes <= from {
                continue;
            }
            if opens > from {
                closed.push(Closed { from, until: opens });
            }
            from = closes;
        }
        closed
    }

    pub fn closed_until(self, now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        self.closed(now, zone, DAYS_TO_THE_NEXT_OPENING)
            .first()
            .filter(|closed| closed.from == now)
            .map(|closed| closed.until)
    }

    pub fn last_closed_at(self, now: Timestamp, zone: &TimeZone) -> Timestamp {
        let today = now.to_zoned_datetime(zone.clone()).date();
        (-1..=0)
            .filter_map(|day| self.begun_on(today, day, zone))
            .find(|(opens, closes)| (*opens..*closes).contains(&now))
            .map_or(now, |(opens, _)| opens)
    }

    fn begun_on(self, today: Date, day: i64, zone: &TimeZone) -> Option<(Timestamp, Timestamp)> {
        let on = today.checked_add(Span::new().try_days(day).ok()?).ok()?;
        let ends_on = if self.end > self.start {
            on
        } else {
            on.tomorrow().ok()?
        };
        let opens = first_reached(on.to_datetime(self.start), zone)?;
        let closes = first_reached(ends_on.to_datetime(self.end), zone)?;
        (opens < closes).then_some((opens, closes))
    }
}

fn first_reached(on: DateTime, zone: &TimeZone) -> Option<Timestamp> {
    let placed = zone.to_ambiguous_timestamp(on);
    let skipped = matches!(placed.offset(), AmbiguousOffset::Gap { .. });
    let earlier = placed.earlier().ok()?;
    if skipped {
        zone.following(earlier)
            .next()
            .map(|change| change.timestamp())
    } else {
        Some(earlier)
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;
    use jiff::tz::TimeZone;
    use jiff::{SignedDuration, Timestamp};

    use super::Hours;

    fn hours(text: &str) -> Hours {
        text.parse().unwrap()
    }

    fn turns(text: &str, zone: &str, day: (i16, i8, i8), days: i64) -> Vec<String> {
        let zone = TimeZone::get(zone).unwrap();
        let from = date(day.0, day.1, day.2)
            .to_zoned_datetime(zone.clone())
            .unwrap();
        let minutes = days * 24 * 60;
        let mut open = None;
        let mut turns = Vec::new();
        for minute in 0..minutes {
            let at: Timestamp = from.timestamp() + SignedDuration::from_mins(minute);
            let closed_until = hours(text).closed_until(at, &zone);
            let is_open = closed_until.is_none();
            assert_eq!(hours(text).last_closed_at(at, &zone) == at, {
                !is_open || open == Some(false)
            });
            if open.is_some_and(|open| open != is_open) {
                turns.push(
                    at.to_zoned_datetime(zone.clone())
                        .strftime(if is_open {
                            "opens %d %H:%M %Z"
                        } else {
                            "closes %d %H:%M %Z"
                        })
                        .to_string(),
                );
            }
            open = Some(is_open);
        }
        turns
    }

    #[test]
    fn hours_across_midnight_and_within_a_day_open_and_close_at_their_wall_clock_times() {
        assert_eq!(
            turns("22:00-08:00", "UTC", (2026, 12, 1), 2),
            [
                "closes 01 08:00 UTC",
                "opens 01 22:00 UTC",
                "closes 02 08:00 UTC",
                "opens 02 22:00 UTC"
            ]
        );
        assert_eq!(
            turns("09:00-17:30", "UTC", (2026, 12, 1), 1),
            ["opens 01 09:00 UTC", "closes 01 17:30 UTC"]
        );
    }

    #[test]
    fn on_the_days_the_clocks_change_hours_keep_the_wall_clock_times() {
        let spring = (2026, 3, 28);
        let autumn = (2026, 10, 24);
        for (day, after) in [(spring, "CEST"), (autumn, "CET")] {
            let before = if after == "CEST" { "CET" } else { "CEST" };
            let (first, second) = (day.2, day.2 + 1);
            assert_eq!(
                turns("22:00-08:00", "Europe/Berlin", day, 2),
                [
                    format!("closes {first} 08:00 {before}"),
                    format!("opens {first} 22:00 {before}"),
                    format!("closes {second} 08:00 {after}"),
                    format!("opens {second} 22:00 {after}"),
                ]
            );
        }
    }

    #[test]
    fn a_time_the_clocks_skip_counts_as_reached_when_they_jump_over_it() {
        let night = (2026, 3, 29);
        assert_eq!(
            turns("02:30-06:00", "Europe/Berlin", night, 1),
            ["opens 29 03:00 CEST", "closes 29 06:00 CEST"]
        );
        assert_eq!(
            turns("01:00-02:30", "Europe/Berlin", night, 1),
            ["opens 29 01:00 CET", "closes 29 03:00 CEST"]
        );
    }

    #[test]
    fn a_time_that_comes_twice_counts_the_first_time_only() {
        let night = (2026, 10, 25);
        assert_eq!(
            turns("01:00-02:30", "Europe/Berlin", night, 1),
            ["opens 25 01:00 CEST", "closes 25 02:30 CEST"]
        );
        assert_eq!(
            turns("02:30-06:00", "Europe/Berlin", night, 1),
            ["opens 25 02:30 CEST", "closes 25 06:00 CET"]
        );
    }

    #[test]
    fn hours_read_back_as_written_and_what_is_no_span_of_the_day_is_refused() {
        assert_eq!(hours("22:00-08:00").to_string(), "22:00-08:00");
        for wrong in [
            "",
            "22:00",
            "22:00-",
            "22-08",
            "22:00-24:00",
            "22:00:30-08:00",
            "22:00-08:00-09:00",
            "08:00-08:00",
        ] {
            let refused = wrong.parse::<Hours>().unwrap_err();
            assert!(refused.contains("22:00-08:00"), "{refused}");
        }
    }
}
