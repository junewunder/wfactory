use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use machines::manager_watch::{Event, State};
use machines::{Illegal, Machine, step};
use serde::{Deserialize, Serialize};

use crate::machine_folder::create_for_owner_alone;
use crate::run::{Ran, RunError};

pub const UNANSWERED_CALLS_THAT_SHOW_A_SLOW_MANAGER: usize = 5;
pub const MANAGER_JUDGED_OVER: SignedDuration = SignedDuration::from_mins(10);

const MANAGER_CALLS: &str = "manager-calls";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlowManager {
    pub since: Timestamp,
    pub last_unanswered: Timestamp,
    pub unanswered: usize,
    pub units: Option<UnitsHeld>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitsHeld {
    pub units: u64,
    pub failed: u64,
    pub counted_at: Timestamp,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Calls {
    unanswered_lately: Vec<Timestamp>,
    slow: Option<SlowManager>,
}

fn is_over(last_unanswered: Timestamp, now: Timestamp) -> bool {
    now.duration_since(last_unanswered) >= MANAGER_JUDGED_OVER
}

impl Calls {
    fn state(&self) -> State {
        match self.slow {
            Some(_) => State::Slow,
            None => State::INITIAL,
        }
    }

    fn moves(&self, event: Event) -> Result<(), Illegal> {
        let from = self.state();
        let to = step(from, event)?;
        tracing::info!(
            name: "os.manager_moved",
            machine = State::NAME,
            from = %from,
            event = %event,
            to = %to,
            "os.manager_moved"
        );
        Ok(())
    }

    fn gave_no_answer(&mut self, now: Timestamp) -> Result<(), Illegal> {
        if let Some(slow) = &mut self.slow {
            slow.unanswered = slow.unanswered.saturating_add(1);
            slow.last_unanswered = slow.last_unanswered.max(now);
            return Ok(());
        }
        self.unanswered_lately.retain(|at| !is_over(*at, now));
        self.unanswered_lately.push(now);
        if self.unanswered_lately.len() < UNANSWERED_CALLS_THAT_SHOW_A_SLOW_MANAGER {
            return Ok(());
        }
        self.moves(Event::LeaveCallsUnanswered)?;
        let lately = std::mem::take(&mut self.unanswered_lately);
        self.slow = Some(SlowManager {
            since: lately.iter().copied().min().unwrap_or(now),
            last_unanswered: lately.iter().copied().max().unwrap_or(now),
            unanswered: lately.len(),
            units: None,
        });
        Ok(())
    }

    fn answered_in_time(&mut self, now: Timestamp) -> Result<(), Illegal> {
        self.unanswered_lately.retain(|at| !is_over(*at, now));
        if self
            .slow
            .as_ref()
            .is_some_and(|slow| is_over(slow.last_unanswered, now))
        {
            self.moves(Event::AnswerInTime)?;
            self.slow = None;
        }
        Ok(())
    }
}

pub(crate) struct ManagerCalls {
    path: PathBuf,
}

impl ManagerCalls {
    pub(crate) fn beside(admission_lock: &Path) -> ManagerCalls {
        ManagerCalls {
            path: admission_lock.with_extension(MANAGER_CALLS),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn heard(
        &self,
        ran: &Result<Ran, RunError>,
        (took, limit): (Duration, Duration),
        in_time: Duration,
        now: Timestamp,
    ) {
        let kept = match ran {
            Err(RunError::NoAnswer(_)) if limit >= in_time => self.change(true, |calls| {
                calls.gave_no_answer(now).map_err(std::io::Error::other)
            }),
            Ok(ran) if ran.succeeded() && took < in_time => self.change(false, |calls| {
                calls.answered_in_time(now).map_err(std::io::Error::other)
            }),
            _ => return,
        };
        self.tell_if_not_kept(kept);
    }

    pub(crate) fn counted(&self, units: UnitsHeld) {
        let kept = self.change(false, |calls| {
            if let Some(slow) = &mut calls.slow {
                slow.units = Some(units);
            }
            Ok(())
        });
        self.tell_if_not_kept(kept);
    }

    pub(crate) fn slow(&self) -> Option<SlowManager> {
        let read = File::open(&self.path).and_then(|mut file| {
            file.lock_shared()?;
            read_calls(&mut file)
        });
        match read {
            Ok(calls) => calls.slow,
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => {
                tracing::warn!(name: "os.manager_calls_unread", path = %self.path.display(), why = %error, "os.manager_calls_unread");
                None
            }
        }
    }

    fn tell_if_not_kept(&self, kept: std::io::Result<()>) {
        if let Err(error) = kept {
            tracing::warn!(name: "os.manager_calls_not_kept", path = %self.path.display(), why = %error, "os.manager_calls_not_kept");
        }
    }

    fn change(
        &self,
        begins_the_file: bool,
        change: impl FnOnce(&mut Calls) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        if begins_the_file && let Some(dir) = self.path.parent() {
            create_for_owner_alone(dir)?;
        }
        if !begins_the_file {
            match std::fs::metadata(&self.path) {
                Ok(found) if found.len() > 0 => {}
                Ok(_) => return Ok(()),
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(begins_the_file)
            .truncate(false)
            .open(&self.path)?;
        file.lock()?;
        let before = read_calls(&mut file)?;
        let mut after = Calls {
            unanswered_lately: before.unanswered_lately.clone(),
            slow: before.slow.clone(),
        };
        change(&mut after)?;
        if after == before {
            return Ok(());
        }
        let text = if after == Calls::default() {
            String::new()
        } else {
            serde_json::to_string(&after)?
        };
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(text.as_bytes())
    }
}

fn read_calls(file: &mut File) -> std::io::Result<Calls> {
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(serde_json::from_str(&text).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use machines::manager_watch::State;

    use super::{Calls, MANAGER_JUDGED_OVER, UNANSWERED_CALLS_THAT_SHOW_A_SLOW_MANAGER};

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn after(unanswered: &[i64]) -> Calls {
        let mut calls = Calls::default();
        for second in unanswered {
            calls.gave_no_answer(at(*second)).unwrap();
        }
        calls
    }

    #[test]
    fn enough_unanswered_calls_close_together_show_a_slow_manager_even_with_good_ones_between() {
        let mut calls = Calls::default();
        for call in 1..=UNANSWERED_CALLS_THAT_SHOW_A_SLOW_MANAGER {
            assert_eq!(calls.state(), State::Answers, "before call {call}");
            let second = i64::try_from(call).unwrap() * 100;
            calls.gave_no_answer(at(second)).unwrap();
            calls.answered_in_time(at(second + 1)).unwrap();
        }
        let slow = calls.slow.unwrap();
        assert_eq!((slow.since, slow.last_unanswered), (at(100), at(500)));
        assert_eq!(slow.unanswered, UNANSWERED_CALLS_THAT_SHOW_A_SLOW_MANAGER);
    }

    #[test]
    fn unanswered_calls_far_apart_never_add_up() {
        assert_eq!(
            after(&[0, 300, 600, 900, 1200, 1500]).state(),
            State::Answers
        );
        let mut calls = after(&[0]);
        calls.answered_in_time(at(600)).unwrap();
        assert_eq!(calls, Calls::default());
    }

    #[test]
    fn a_slow_manager_is_over_at_the_first_answer_ten_minutes_after_the_last_unanswered_call() {
        let mut calls = after(&[0, 1, 2, 3, 4, 400]);
        assert_eq!(calls.slow.as_ref().unwrap().unanswered, 6);
        let quiet = at(400) + MANAGER_JUDGED_OVER;
        calls
            .answered_in_time(quiet - SignedDuration::from_secs(1))
            .unwrap();
        assert_eq!(calls.state(), State::Slow);
        calls.answered_in_time(quiet).unwrap();
        assert_eq!(calls, Calls::default());
    }
}
