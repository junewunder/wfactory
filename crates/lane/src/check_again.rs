use jiff::{SignedDuration, Timestamp};
use rusqlite::params;
use serde::Serialize;

use crate::check::{CheckRecord, Judged, RunCheck};
use crate::clock::Stopwatch;
use crate::journal::{InFlight, refuse_unless_live};
use crate::session::Candidate;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub const CHECK_PAUSE_STEP: &str = "check_pause";
pub const DEFAULT_CHECKS_RUN_AGAIN: u32 = 3;
pub const FIRST_CHECK_PAUSE: SignedDuration = SignedDuration::from_mins(1);
pub const LONGEST_CHECK_PAUSE: SignedDuration = SignedDuration::from_mins(15);

pub fn check_pause_after(tries: u32) -> SignedDuration {
    let doubled = 2_i32.saturating_pow(tries.saturating_sub(1));
    FIRST_CHECK_PAUSE
        .saturating_mul(doubled)
        .min(LONGEST_CHECK_PAUSE)
}

pub fn no_verdict_in(tries: u32, last: &str) -> String {
    if tries == 1 {
        return last.to_owned();
    }
    format!(
        "no verdict in {tries} tries on the same commit, the first and {} more; the last: {last}",
        tries - 1
    )
}

#[derive(Serialize)]
struct CheckPauseInput<'a> {
    check: &'a str,
    commit: &'a str,
    tries: u32,
    why: &'a str,
}

impl Cx<'_> {
    pub(crate) fn check_until_it_runs(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        check: &RunCheck,
    ) -> Result<CheckRecord, Stop> {
        let mut tries = 1;
        loop {
            let mut record = self.check_by_running(workspace, candidate, check)?;
            let Judged::NoVerdict { why } = &mut record.judged else {
                return Ok(record);
            };
            let runs_again = match self.next_step_kind()? {
                Some(journaled) => journaled == CHECK_PAUSE_STEP,
                None => {
                    !record.stopped
                        && !record.ran_no_test
                        && tries <= self.settings.checks_run_again
                }
            };
            if !runs_again {
                *why = no_verdict_in(tries, why);
                return Ok(record);
            }
            let input = CheckPauseInput {
                check: &check.name,
                commit: candidate.commit(),
                tries,
                why,
            };
            self.step(CHECK_PAUSE_STEP, &input, |cx, in_flight| {
                cx.pause_before_the_next_try(&input, in_flight)
            })?;
            tries += 1;
        }
    }

    fn pause_before_the_next_try(
        &mut self,
        paused_for: &CheckPauseInput<'_>,
        in_flight: InFlight,
    ) -> Result<(), Stop> {
        let pause = check_pause_after(paused_for.tries);
        tracing::warn!(
            name: "check.runs_again",
            unit = self.unit.id.0,
            attempt = self.attempt,
            check = paused_for.check,
            commit = paused_for.commit,
            tries = paused_for.tries,
            why = paused_for.why,
            pause = %format!("{pause:#}"),
            resuming = in_flight.resuming,
            "check.runs_again"
        );
        self.sit_out(pause, in_flight)
    }

    pub(crate) fn sit_out(
        &mut self,
        pause: SignedDuration,
        in_flight: InFlight,
    ) -> Result<(), Stop> {
        let paused = Stopwatch::since(self.clock, self.began_at(in_flight.effect)?);
        loop {
            self.keep_lease(self.clock.now())?;
            refuse_unless_live(self.fence, self.store.sql()?, self.unit.id, self.attempt)?;
            let left = pause.saturating_sub(paused.elapsed(self.clock));
            if left <= SignedDuration::ZERO {
                return Ok(());
            }
            self.clock.sleep(left.min(self.settings.poll));
        }
    }

    fn began_at(&self, effect: i64) -> Result<Timestamp, Error> {
        let at: i64 = self.store.sql()?.query_row(
            "SELECT started_at FROM effect WHERE id = ?1",
            params![effect],
            |row| row.get(0),
        )?;
        Timestamp::from_millisecond(at).map_err(|_| Error::Corrupt {
            effect,
            column: "started_at",
            value: at.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::{LONGEST_CHECK_PAUSE, check_pause_after, no_verdict_in};

    #[test]
    fn each_pause_is_twice_the_one_before_up_to_the_longest() {
        let mins = |tries| check_pause_after(tries).as_mins();
        assert_eq!([1, 2, 3, 4, 5].map(mins), [1, 2, 4, 8, 15]);
        assert_eq!(check_pause_after(u32::MAX), LONGEST_CHECK_PAUSE);
        assert!(check_pause_after(1) > SignedDuration::ZERO);
    }

    #[test]
    fn a_single_try_keeps_its_cause_and_more_are_counted() {
        assert_eq!(no_verdict_in(1, "stopped"), "stopped");
        assert_eq!(
            no_verdict_in(4, "could not run: exit 75"),
            "no verdict in 4 tries on the same commit, the first and 3 more; the last: could not run: exit 75"
        );
    }
}
