use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::stack_check::{Event, State};
use machines::{Illegal, Machine, step};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::usage::{read_kept, write_kept};

pub const STACK_CHECK_FILE: &str = "stack-check.json";
pub const FIRST_STACK_CHECK_WAIT: SignedDuration = SignedDuration::from_mins(10);
pub const LONGEST_STACK_CHECK_WAIT: SignedDuration = SignedDuration::from_mins(60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CannotRun {
    pub since: Timestamp,
    pub until: Timestamp,
    pub in_a_row: u32,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackCheck {
    unsure: bool,
    cannot_run: Option<CannotRun>,
}

fn wait_after(in_a_row: u32) -> SignedDuration {
    let doublings = in_a_row.saturating_sub(1).min(16);
    FIRST_STACK_CHECK_WAIT
        .saturating_mul(1i32 << doublings)
        .min(LONGEST_STACK_CHECK_WAIT)
}

fn file(state_dir: &Path) -> PathBuf {
    state_dir.join(STACK_CHECK_FILE)
}

pub fn stack_check(state_dir: &Path) -> StackCheck {
    read_kept(&file(state_dir))
}

impl StackCheck {
    pub fn state(&self) -> State {
        match (&self.cannot_run, self.unsure) {
            (Some(_), _) => State::CannotRun,
            (None, true) => State::Unsure,
            (None, false) => State::INITIAL,
        }
    }

    pub fn cannot_run(&self) -> Option<&CannotRun> {
        self.cannot_run.as_ref()
    }

    pub(crate) fn keep(&self, state_dir: &Path) -> Result<(), Error> {
        write_kept(&file(state_dir), self)
    }

    pub(crate) fn moved(&mut self, event: Event, why: &str, now: Timestamp) -> Result<(), Illegal> {
        let from = self.state();
        let to = step(from, event)?;
        self.unsure = to == State::Unsure;
        self.cannot_run = (to == State::CannotRun).then(|| {
            let before = self.cannot_run.as_ref();
            let in_a_row = before.map_or(0, |last| last.in_a_row).saturating_add(1);
            CannotRun {
                since: before.map_or(now, |last| last.since),
                until: now.saturating_add(wait_after(in_a_row)).unwrap_or(now),
                in_a_row,
                why: why.to_owned(),
            }
        });
        tracing::info!(
            name: "stack_check.moved",
            machine = State::NAME,
            from = %from,
            event = %event,
            to = %to,
            why,
            in_a_row = self.cannot_run.as_ref().map(|last| last.in_a_row),
            until = self.cannot_run.as_ref().map(|last| last.until.to_string()),
            "stack_check.moved"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use machines::stack_check::{Event, State};

    use super::{StackCheck, stack_check};

    #[test]
    fn each_branch_without_a_verdict_lengthens_the_wait_up_to_an_hour_and_an_answer_forgets_them() {
        let mut check = StackCheck::default();
        let mut now = Timestamp::UNIX_EPOCH;
        let mut waits = Vec::new();
        for _ in 0..5 {
            check
                .moved(Event::NoVerdictOnTheBranch, "killed for memory", now)
                .unwrap();
            let last = check.cannot_run().unwrap();
            assert_eq!(last.since, Timestamp::UNIX_EPOCH);
            waits.push(last.until.duration_since(now).as_mins());
            now = last.until;
        }
        assert_eq!(waits, [10, 20, 40, 60, 60]);
        check.moved(Event::Answered, "", now).unwrap();
        assert_eq!(check, StackCheck::default());
        check
            .moved(Event::NoVerdictOnTheBranch, "killed for memory", now)
            .unwrap();
        let last = check.cannot_run().unwrap();
        assert_eq!(last.since, now);
        assert_eq!(last.until, now + SignedDuration::from_mins(10));
    }

    #[test]
    fn what_the_check_said_last_is_read_back_from_the_state_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(stack_check(dir.path()).state(), State::Answering);
        let mut check = StackCheck::default();
        for event in [Event::NoVerdictOnAStack, Event::NoVerdictOnTheBranch] {
            check
                .moved(event, "killed for memory", Timestamp::UNIX_EPOCH)
                .unwrap();
            check.keep(dir.path()).unwrap();
            assert_eq!(stack_check(dir.path()), check);
        }
    }
}
