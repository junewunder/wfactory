use jiff::{SignedDuration, Timestamp};

const RECORD_AHEAD: SignedDuration = SignedDuration::from_mins(5);

pub(crate) fn ahead_of(at: Timestamp, now: Timestamp) -> bool {
    at > now.saturating_add(RECORD_AHEAD).unwrap_or(now)
}
