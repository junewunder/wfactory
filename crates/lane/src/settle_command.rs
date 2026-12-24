use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::settle_command::{Event, State};
use machines::{Machine, step};
use serde::{Deserialize, Serialize};

use crate::stack_check::CannotRun;
use crate::usage::{read_kept, write_kept};

pub const NOT_SETTLED_EXIT: u8 = 3;
pub const SETTLE_COMMAND_FILE: &str = "settle-command.json";
pub const FIRST_SETTLE_COMMAND_WAIT: SignedDuration = SignedDuration::from_mins(1);
pub const CONFLICTS_WAIT_FOR_THE_COMMAND: SignedDuration = SignedDuration::from_mins(10);
pub const LONGEST_SETTLE_COMMAND_WAIT: SignedDuration = SignedDuration::from_mins(15);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettleCommand {
    cannot_run: Option<CannotRun>,
}

fn file(state_dir: &Path) -> PathBuf {
    state_dir.join(SETTLE_COMMAND_FILE)
}

pub fn settle_command(state_dir: &Path) -> SettleCommand {
    read_kept(&file(state_dir))
}

impl SettleCommand {
    pub fn cannot_run(&self) -> Option<&CannotRun> {
        self.cannot_run.as_ref()
    }

    pub(crate) fn hands_over_at(&self) -> Option<Timestamp> {
        let since = self.cannot_run.as_ref()?.since;
        Some(since + CONFLICTS_WAIT_FOR_THE_COMMAND)
    }

    fn state(&self) -> State {
        match self.cannot_run {
            Some(_) => State::CannotRun,
            None => State::INITIAL,
        }
    }

    pub(crate) fn moved(
        &mut self,
        event: Event,
        why: &str,
        (began, now): (Timestamp, Timestamp),
        state_dir: &Path,
    ) {
        let from = self.state();
        if from == State::INITIAL && event != Event::CouldNotRun {
            return;
        }
        let to = match step(from, event) {
            Ok(to) => to,
            Err(illegal) => {
                tracing::warn!(name: "settle_command.illegal", why = %illegal, "settle_command.illegal");
                return;
            }
        };
        let before = self.cannot_run.take();
        self.cannot_run = (to == State::CannotRun).then(|| {
            let in_a_row = before.as_ref().map_or(0, |last| last.in_a_row) + 1;
            let wait = FIRST_SETTLE_COMMAND_WAIT
                .saturating_mul(1i32 << (in_a_row - 1).min(16))
                .min(LONGEST_SETTLE_COMMAND_WAIT);
            CannotRun {
                since: before.map_or(began, |last| last.since),
                until: now.saturating_add(wait).unwrap_or(now),
                in_a_row,
                why: why.to_owned(),
            }
        });
        let until = self.cannot_run.as_ref().map(|last| last.until.to_string());
        tracing::info!(name: "settle_command.moved", machine = State::NAME, from = %from, event = %event, to = %to, why, until, "settle_command.moved");
        if let Err(error) = write_kept(&file(state_dir), self) {
            tracing::warn!(name: "settle_command.not_kept", why = %error, "settle_command.not_kept");
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use machines::settle_command::Event;

    use super::settle_command;

    #[test]
    fn a_command_that_cannot_run_is_kept_with_a_growing_wait_until_it_judged_a_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let mut command = settle_command(dir.path());
        let mut now = Timestamp::UNIX_EPOCH;
        let (mut waits, mut hands_over) = (Vec::new(), Vec::new());
        for _ in 0..6 {
            command.moved(Event::CouldNotRun, "exit 127", (now, now), dir.path());
            let last = command.cannot_run().unwrap();
            assert_eq!(last.since, Timestamp::UNIX_EPOCH);
            waits.push(last.until.duration_since(now).as_mins());
            now = last.until;
            hands_over.push(command.hands_over_at().is_some_and(|at| at <= now));
            assert_eq!(settle_command(dir.path()), command);
        }
        assert_eq!(waits, [1, 2, 4, 8, 15, 15]);
        assert_eq!(hands_over, [false, false, false, true, true, true]);
        command.moved(Event::Judged, "", (now, now), dir.path());
        assert_eq!(command.cannot_run(), None);
        assert_eq!(settle_command(dir.path()), command);
    }
}
