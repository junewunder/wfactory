use std::str::FromStr;

use jiff::SignedDuration;
use machines::job;
use machines::unit::State;
use strum::IntoEnumIterator;

pub(super) fn parse_overseer(text: &str) -> Result<String, String> {
    if text.trim().is_empty() || text.chars().any(char::is_control) {
        return Err(format!(
            "{text:?} is not an overseer's name: give one line that is not blank, such as thread-7"
        ));
    }
    Ok(text.trim().to_owned())
}

pub(super) fn parse_reason(text: &str) -> Result<String, String> {
    if text.trim().is_empty() || text.chars().any(char::is_control) {
        return Err(format!(
            "{text:?} is no reason: give one line that is not blank, such as \"testing the login page\""
        ));
    }
    Ok(text.trim().to_owned())
}

pub(super) fn calls_left(text: &str) -> Result<crate::session_end::CallsLeft, String> {
    serde_json::from_str(text)
        .map_err(|error| format!("not what a session's tool server leaves to copy: {error}"))
}

pub(super) fn parse_cursor(text: &str) -> Result<tracker::Cursor, String> {
    text.parse()
        .map_err(|error: tracker::Error| error.to_string())
}

pub(super) fn parse_grantable(text: &str) -> Result<tracker::Grantable, String> {
    text.parse().map_err(|_| {
        let actions: Vec<String> = tracker::Grantable::iter()
            .map(|action| action.to_string())
            .collect();
        format!(
            "{text:?} is not an action to grant: use one of {}",
            actions.join(", ")
        )
    })
}

pub(super) fn parse_most(text: &str) -> Result<usize, String> {
    text.parse()
        .ok()
        .filter(|most| *most > 0)
        .ok_or_else(|| format!("{text:?} is not a number of pull requests above 0"))
}

pub(super) fn parse_job_state(text: &str) -> Result<job::State, String> {
    job::State::from_str(text).map_err(|_| {
        let states: Vec<String> = job::State::iter().map(|state| state.to_string()).collect();
        format!(
            "{text:?} is not a job state: use one of {}",
            states.join(", ")
        )
    })
}

pub(super) fn parse_env(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((key, value)) if !key.is_empty() => Ok((key.to_owned(), value.to_owned())),
        _ => Err(format!("{text:?} is not K=V with a name before the =")),
    }
}

pub(super) fn parse_passed(text: &str) -> Result<String, String> {
    match crate::job_variables::refused_name(text) {
        Some(why) => Err(why),
        None => Ok(text.to_owned()),
    }
}

pub(super) fn parse_slot(text: &str) -> Result<String, String> {
    if jobs::is_slot_name(text) {
        Ok(text.to_owned())
    } else {
        Err(format!("{text:?} {}", jobs::SLOT_NAME_RULE))
    }
}

pub fn parse_size(text: &str) -> Result<u64, String> {
    jobs::parse_size(text)
}

pub(super) fn parse_kind_count(text: &str) -> Result<(String, u32), String> {
    let (name, lanes) = text
        .split_once('=')
        .ok_or_else(|| format!("{text:?} is not KIND=N, such as issues=2"))?;
    let lanes = lanes
        .parse()
        .map_err(|_| format!("{text:?}: {lanes:?} is not a number of lanes"))?;
    if name.is_empty() {
        return Err(format!("{text:?} names no kind of lane, such as issues=2"));
    }
    Ok((name.to_owned(), lanes))
}

pub(super) fn parse_reading(text: &str) -> Result<f64, String> {
    text.parse()
        .ok()
        .filter(|value: &f64| value.is_finite())
        .ok_or_else(|| format!("{text:?} is not a number: give one such as 1475 or 0.82"))
}

const SCRATCH_NAME_BYTES_AT_MOST: usize = 100;

pub(super) fn parse_scratch_name(text: &str) -> Result<String, String> {
    let is_one_name = !text.trim().is_empty()
        && text.len() <= SCRATCH_NAME_BYTES_AT_MOST
        && !text.starts_with('.')
        && !text.contains("..")
        && !text.contains(|letter: char| letter == '/' || letter.is_control());
    if is_one_name {
        Ok(text.to_owned())
    } else {
        Err(format!(
            "{text:?} does not name a scratch folder: give one name such as calls, of at most {SCRATCH_NAME_BYTES_AT_MOST} bytes, with no slash, no `..` and no dot at its start"
        ))
    }
}

pub(super) fn parse_label(text: &str) -> Result<String, String> {
    if tracker::is_label_name(text) {
        Ok(text.to_owned())
    } else {
        Err(format!(
            "{text:?} is not a label name: {}",
            tracker::LABEL_NAME_RULE
        ))
    }
}

pub(super) fn parse_only_label(text: &str) -> Result<String, String> {
    if text == tracker::EVERY_LABEL {
        Ok(text.to_owned())
    } else {
        parse_label(text)
    }
}

pub(super) fn parse_json(text: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(text).map_err(|error| {
        format!("{text:?} is not one JSON value: {error}; quote a string as '\"text\"'")
    })
}

pub(super) fn parse_state(text: &str) -> Result<State, String> {
    State::from_str(text).map_err(|_| {
        let states: Vec<String> = State::iter().map(|state| state.to_string()).collect();
        format!(
            "{text:?} is not a unit state: use one of {}",
            states.join(", ")
        )
    })
}

pub(super) fn parse_place(text: &str) -> Result<tracker::Place, String> {
    text.parse().map_err(|_| {
        let places: Vec<String> = tracker::Place::iter()
            .map(|place| place.to_string())
            .collect();
        format!(
            "{text:?} is not a place to search: use one of {}",
            places.join(", ")
        )
    })
}

pub const MIN_ROOM_POLL: SignedDuration = SignedDuration::from_millis(100);

pub fn parse_room_poll(text: &str) -> Result<SignedDuration, String> {
    let poll = parse_duration(text)?;
    if poll > jobs::MAX_ROOM_POLL {
        return Err(format!(
            "{text:?} is more than {:#}: a wait that asks less often is lost from job room between its beats",
            jobs::MAX_ROOM_POLL
        ));
    }
    if poll < MIN_ROOM_POLL {
        return Err(format!(
            "{text:?} is less than {MIN_ROOM_POLL:#}: every ask reads each running job from the job runner"
        ));
    }
    Ok(poll)
}

pub fn parse_report_window(text: &str) -> Result<SignedDuration, String> {
    if let Some(days) = text.strip_suffix('d')
        && let Ok(days) = days.parse::<u32>()
        && days > 0
    {
        return Ok(SignedDuration::from_hours(i64::from(days) * 24));
    }
    parse_duration(text)
}

pub fn parse_duration(text: &str) -> Result<SignedDuration, String> {
    let ttl = SignedDuration::from_str(text)
        .map_err(|error| format!("{text:?} is not a duration such as 90s, 30m or 2h: {error}"))?;
    if ttl <= SignedDuration::ZERO {
        return Err(format!("{text:?} is not a positive duration"));
    }
    Ok(ttl)
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::parse_duration;

    #[test]
    fn a_duration_takes_seconds_minutes_and_hours() {
        assert_eq!(parse_duration("90s"), Ok(SignedDuration::from_secs(90)));
        assert_eq!(parse_duration("30m"), Ok(SignedDuration::from_mins(30)));
        assert_eq!(parse_duration("2h"), Ok(SignedDuration::from_hours(2)));
        assert!(parse_duration("0s").is_err());
        assert!(parse_duration("soon").is_err());
    }

    #[test]
    fn the_week_in_report_help_is_seven_full_days() {
        assert_eq!(
            super::parse_report_window("7d"),
            Ok(SignedDuration::from_hours(168))
        );
        for invalid in ["0d", "-1d", "9999999999999999999999d"] {
            assert!(
                super::parse_report_window(invalid).is_err(),
                "Reject invalid report window {invalid}"
            );
        }
    }

    #[test]
    fn a_size_takes_bytes_and_binary_suffixes() {
        assert_eq!(super::parse_size("512M"), Ok(512 << 20));
        assert_eq!(super::parse_size("2G"), Ok(2 << 30));
        assert_eq!(super::parse_size("64K"), Ok(64 << 10));
        assert_eq!(super::parse_size("1048576"), Ok(1_048_576));
        assert!(super::parse_size("0").is_err());
        assert!(super::parse_size("2GB").is_err());
        assert!(super::parse_size("lots").is_err());
        assert!(super::parse_size("99999999999T").is_err());
    }

    #[test]
    fn an_env_pair_needs_a_name() {
        assert_eq!(
            super::parse_env("K=a=b"),
            Ok((String::from("K"), String::from("a=b")))
        );
        assert!(super::parse_env("=v").is_err());
        assert!(super::parse_env("novalue").is_err());
    }

    #[test]
    fn a_bad_state_lists_every_state_including_parked() {
        let refused = super::parse_state("later").unwrap_err();
        assert!(refused.contains("parked"), "{refused}");
        assert_eq!(super::parse_state("parked"), Ok(super::State::Parked));
    }
}
