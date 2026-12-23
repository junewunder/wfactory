use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::claim_hold::{Event, State};
use serde::{Deserialize, Serialize};

use crate::github::write_github;
use crate::work::{hold, name_free};
use crate::{Clock, Error, NameGuard};

pub const CLAIM_HOLD_DIR: &str = "claim-hold";
const LOCK: &str = "up";
const RECORD: &str = "hold.json";

pub const HELD_RELOOK: SignedDuration = SignedDuration::from_secs(5);
pub const LAST_LOOK_TAKES: SignedDuration = SignedDuration::from_secs(30);
pub const THE_MOVE_TAKES: SignedDuration = SignedDuration::from_mins(3);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimsHeld {
    pub why: String,
    pub since: Timestamp,
    pub until: Timestamp,
    pub last_held_at: Timestamp,
}

pub struct ClaimHold<'a> {
    state: State,
    held: ClaimsHeld,
    record: PathBuf,
    clock: &'a dyn Clock,
    _lock: NameGuard,
}

fn record_of(state_dir: &Path) -> PathBuf {
    state_dir.join(CLAIM_HOLD_DIR).join(RECORD)
}

impl<'a> ClaimHold<'a> {
    pub fn begin(
        state_dir: &Path,
        why: &str,
        give_up_at: Timestamp,
        clock: &'a dyn Clock,
    ) -> Result<ClaimHold<'a>, Error> {
        let lock = hold(state_dir, CLAIM_HOLD_DIR, LOCK).map_err(|error| match error {
            Error::NameTaken { .. } => Error::ClaimsAlreadyHeld,
            other => other,
        })?;
        let now = clock.now();
        let mut begun = ClaimHold {
            state: State::INITIAL,
            held: ClaimsHeld {
                why: why.to_owned(),
                since: now,
                until: later(give_up_at, LAST_LOOK_TAKES),
                last_held_at: now,
            },
            record: record_of(state_dir),
            clock,
            _lock: lock,
        };
        begun.write()?;
        begun.on(Event::Hold)?;
        Ok(begun)
    }

    pub fn until(&self) -> Timestamp {
        self.held.until
    }

    pub fn has_lapsed(&self) -> bool {
        self.clock.now() >= self.held.until
    }

    pub fn still_waits(&mut self) {
        self.held.last_held_at = self.clock.now();
        self.write_or_warn();
    }

    pub fn begin_the_move(&mut self) -> Result<(), Error> {
        self.on(Event::BeginTheMove)?;
        let now = self.clock.now();
        self.held.last_held_at = now;
        self.held.until = later(now, THE_MOVE_TAKES);
        self.write()
    }

    fn write(&self) -> Result<(), Error> {
        write_github(&self.record, &self.held).map_err(|source| Error::Io {
            what: "write",
            path: self.record.clone(),
            source,
        })
    }

    fn write_or_warn(&self) {
        if let Err(error) = self.write() {
            tracing::warn!(name: "claims.hold_not_written", why = %error, "claims.hold_not_written");
        }
    }

    fn on(&mut self, event: Event) -> Result<(), Error> {
        let from = self.state;
        self.state = machines::step(from, event)?;
        tracing::info!(
            name: "claims.hold",
            machine = State::NAME,
            from = %from,
            event = %event,
            to = %self.state,
            why = self.held.why,
            until = %self.held.until,
            "claims.hold"
        );
        Ok(())
    }
}

impl Drop for ClaimHold<'_> {
    fn drop(&mut self) {
        let ends = match self.state {
            State::NotHeld => return,
            State::HeldForQuiet => Event::GiveUp,
            State::HeldForTheMove => Event::LetGo,
        };
        let now = self.clock.now();
        self.held.last_held_at = now;
        self.held.until = self.held.until.min(now);
        self.write_or_warn();
        if let Err(error) = self.on(ends) {
            tracing::warn!(name: "claims.hold_not_ended", why = %error, "claims.hold_not_ended");
        }
    }
}

fn later(at: Timestamp, by: SignedDuration) -> Timestamp {
    at.saturating_add(by).unwrap_or(Timestamp::MAX)
}

pub fn last_claim_hold(state_dir: &Path) -> Result<Option<ClaimsHeld>, Error> {
    let path = record_of(state_dir);
    let unread = |source| Error::Io {
        what: "read",
        path: path.clone(),
        source,
    };
    match std::fs::read(&path) {
        Ok(text) => serde_json::from_slice(&text)
            .map(Some)
            .map_err(|error| unread(error.into())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unread(error)),
    }
}

pub fn claims_held(state_dir: &Path, now: Timestamp) -> Option<ClaimsHeld> {
    let read = last_claim_hold(state_dir).and_then(|last| {
        let Some(held) = last.filter(|held| now < held.until) else {
            return Ok(None);
        };
        Ok((!name_free(state_dir, CLAIM_HOLD_DIR, LOCK)?).then_some(held))
    });
    read.unwrap_or_else(|error| {
        tracing::warn!(name: "claims.hold_unread", why = %error, "claims.hold_unread");
        None
    })
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use super::{ClaimHold, ClaimsHeld, LAST_LOOK_TAKES, claims_held, last_claim_hold, record_of};
    use crate::{Clock, Error, VirtualClock};

    const WAIT: SignedDuration = SignedDuration::from_hours(2);

    fn began() -> Timestamp {
        Timestamp::from_second(1_800_000_000).unwrap()
    }

    #[test]
    fn claims_are_held_until_the_hold_ends_and_its_record_says_when_that_was() {
        let dir = tempfile::tempdir().unwrap();
        let clock = VirtualClock::new(began());
        assert_eq!(claims_held(dir.path(), clock.now()), None);
        let mut hold = ClaimHold::begin(dir.path(), "a move", began() + WAIT, &clock).unwrap();
        let held = claims_held(dir.path(), clock.now()).unwrap();
        assert_eq!(
            (held.why.as_str(), held.since, held.until),
            ("a move", began(), began() + WAIT + LAST_LOOK_TAKES)
        );
        assert!(matches!(
            ClaimHold::begin(dir.path(), "another", began() + WAIT, &clock),
            Err(Error::ClaimsAlreadyHeld)
        ));
        clock.advance(SignedDuration::from_mins(5));
        hold.still_waits();
        clock.advance(SignedDuration::from_mins(5));
        hold.begin_the_move().unwrap();
        assert!(
            claims_held(dir.path(), clock.now()).unwrap().until < held.until,
            "a move that hangs holds claims for minutes and not for the rest of the wait"
        );
        drop(hold);
        assert_eq!(claims_held(dir.path(), clock.now()), None);
        assert_eq!(
            last_claim_hold(dir.path()).unwrap().unwrap().last_held_at,
            clock.now()
        );
    }

    #[test]
    fn a_holder_that_hangs_past_its_time_holds_no_claim() {
        let dir = tempfile::tempdir().unwrap();
        let clock = VirtualClock::new(began());
        let hold = ClaimHold::begin(dir.path(), "a move", began() + WAIT, &clock).unwrap();
        clock.advance(WAIT + LAST_LOOK_TAKES);
        assert!(hold.has_lapsed());
        assert_eq!(claims_held(dir.path(), clock.now()), None);
    }

    #[test]
    fn a_record_with_no_holder_or_that_cannot_be_read_holds_no_claim() {
        let dir = tempfile::tempdir().unwrap();
        let clock = VirtualClock::new(began());
        let hold = ClaimHold::begin(dir.path(), "a move", began() + WAIT, &clock).unwrap();
        let left_by_a_killed_up = std::fs::read(record_of(dir.path())).unwrap();
        std::fs::write(record_of(dir.path()), "{").unwrap();
        assert_eq!(claims_held(dir.path(), clock.now()), None);
        drop(hold);
        std::fs::write(record_of(dir.path()), left_by_a_killed_up).unwrap();
        assert_eq!(claims_held(dir.path(), clock.now()), None);
    }

    #[test]
    fn a_lane_reads_the_record_of_a_newer_build_that_says_more() {
        let read: ClaimsHeld = serde_json::from_str(
            r#"{"why":"a move","since":"2027-01-15T08:00:00Z","until":"2027-01-15T10:00:30Z","last_held_at":"2027-01-15T08:00:00Z","by":"a later field"}"#,
        )
        .expect("the lanes of an older build read this file, so keep these fields and their shape");
        assert_eq!(read.why, "a move");
    }
}
