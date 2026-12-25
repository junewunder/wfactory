use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::{Offset, TimeZone};

#[derive(Debug, Clone)]
pub(super) struct LocalTimes {
    zone: TimeZone,
    said_last: Option<(Date, Offset)>,
}

const DATE_AND_SPACE: usize = "2026-12-25 ".len();

impl LocalTimes {
    pub(super) fn new(zone: TimeZone) -> LocalTimes {
        LocalTimes {
            zone,
            said_last: None,
        }
    }

    pub(super) fn starting_over(&self) -> LocalTimes {
        LocalTimes::new(self.zone.clone())
    }

    pub(super) fn say(&mut self, at: Timestamp) -> String {
        let local = at.to_zoned_datetime(self.zone.clone());
        let day = (local.date(), local.offset());
        let as_before = self.said_last.replace(day) == Some(day);
        let format = if as_before {
            "%H:%M:%S"
        } else {
            "%Y-%m-%d %H:%M:%S %Z"
        };
        local.strftime(format).to_string()
    }

    pub(super) fn say_in_a_column(&mut self, at: Timestamp) -> String {
        let before = self.said_last;
        let said = self.say(at);
        if before == self.said_last {
            format!("{:DATE_AND_SPACE$}{said}", "")
        } else {
            said
        }
    }

    pub(super) fn as_a_need_is_written(&self, at: Timestamp) -> String {
        at.to_zoned_datetime(self.zone.clone())
            .strftime("%Y-%m-%dT%H:%M:%S%:z")
            .to_string()
    }

    pub(super) fn first_time_in(&mut self, text: &str) -> String {
        let is_part_of_a_time = |c: char| c.is_ascii_alphanumeric() || "-:.+".contains(c);
        let found = text
            .split(|c| !is_part_of_a_time(c))
            .map(|word| word.trim_end_matches([':', '.']))
            .find_map(|word| Some((word, word.parse::<Timestamp>().ok()?)));
        match found {
            Some((word, at)) => text.replacen(word, &self.say(at), 1),
            None => text.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use jiff::tz::TimeZone;

    use super::LocalTimes;

    fn central_europe() -> LocalTimes {
        LocalTimes::new(TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap())
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn the_date_is_said_only_where_it_changes_and_fractions_never() {
        let mut times = central_europe();
        let said = [
            "2026-12-01T22:59:58.123Z",
            "2026-12-01T22:59:59.999Z",
            "2026-12-01T23:00:00Z",
            "2026-12-01T23:00:01Z",
        ]
        .map(|text| times.say_in_a_column(at(text)));
        assert_eq!(
            said,
            [
                "2026-12-01 23:59:58 CET",
                "           23:59:59",
                "2026-12-02 00:00:00 CET",
                "           00:00:01",
            ]
        );
    }

    #[test]
    fn an_hour_that_comes_twice_is_told_apart() {
        let mut times = central_europe();
        let said = [
            "2026-10-25T00:30:00Z",
            "2026-10-25T01:30:00Z",
            "2026-10-25T01:31:00Z",
        ]
        .map(|text| times.say(at(text)));
        assert_eq!(
            said,
            [
                "2026-10-25 02:30:00 CEST",
                "2026-10-25 02:30:00 CET",
                "02:31:00",
            ]
        );
    }

    #[test]
    fn only_the_first_time_in_a_text_is_made_local() {
        let mut times = central_europe();
        assert_eq!(
            times.first_time_in(
                "not met when checked at 2026-12-01T12:00:00.5Z: due 2026-12-03T12:00:00Z"
            ),
            "not met when checked at 2026-12-01 13:00:00 CET: due 2026-12-03T12:00:00Z"
        );
        assert_eq!(times.first_time_in("not checked yet"), "not checked yet");
    }

    #[test]
    fn a_need_on_a_time_can_still_be_given_back_as_it_is_written() {
        let when = at("2026-07-01T12:00:00Z");
        let written = central_europe().as_a_need_is_written(when);
        assert_eq!(written, "2026-07-01T14:00:00+02:00");
        assert_eq!(at(&written), when);
    }
}
