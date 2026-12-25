use jiff::SignedDuration;
use jobs::JobId;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::check::was_stopped;
use crate::check_again::check_pause_after;
use crate::session::{Ask, SESSION_STEP, Said};
use crate::workspace::Workspace;
use crate::{Cx, Error, Fence, Stop};

pub const REPAIR_PAUSE_STEP: &str = "repair_pause";
pub const REPAIRS_ASKED_AGAIN: usize = 2;
pub const AFTER_A_LOST_REPAIR: &str = "An earlier session was given this same task and was lost before it could answer. Whatever it left in the work tree is committed on this branch, a merge that was under way included, so `git status` does not show it: look with `git log` and `git show`, carry on from there, and resolve any conflict marker still in the files. How it was lost:";

pub fn lost_in_words(lost: &[String]) -> String {
    if let [only] = lost {
        return only.clone();
    }
    let tries: Vec<String> = (1..)
        .zip(lost)
        .map(|(nth, how)| format!("try {nth}: {how}"))
        .collect();
    format!("in each of {} tries; {}", lost.len(), tries.join("; "))
}

fn after_a_lost_repair(ask: &Ask, how: &str) -> Ask {
    Ask {
        prompt: format!("{}\n\n---\n{AFTER_A_LOST_REPAIR} {how}", ask.prompt),
        continues: None,
        ..ask.clone()
    }
}

#[derive(Serialize)]
struct RepairPauseInput<'a> {
    tries: usize,
    why: &'a str,
}

impl Cx<'_> {
    pub(crate) fn repair_until_settled(
        &mut self,
        workspace: &Workspace,
        ask: &Ask,
        rounds: u32,
    ) -> Result<Said, Stop> {
        self.lost_repairs = Some(Vec::new());
        let said = self.session_until_settled(workspace, ask, rounds);
        self.lost_repairs = None;
        said
    }

    pub(crate) fn session_again_if_a_repair_is_lost(
        &mut self,
        workspace: &Workspace,
        ask: &Ask,
    ) -> Result<Said, Stop> {
        let mut next = ask.clone();
        loop {
            let said = self.session(workspace, &next)?;
            let (Said::Lost { how }, Some(lost)) = (&said, &mut self.lost_repairs) else {
                return Ok(said);
            };
            lost.push(how.clone());
            let lost = lost.clone();
            let asks_again = match self.next_step_kind()? {
                Some(journaled) => journaled == REPAIR_PAUSE_STEP,
                None => self.asks_again_after(lost.len()) && !self.last_session_was_stopped()?,
            };
            if !asks_again {
                return Ok(Said::Lost {
                    how: lost_in_words(&lost),
                });
            }
            self.pause_after_a_lost_repair(&RepairPauseInput {
                tries: lost.len(),
                why: how,
            })?;
            next = after_a_lost_repair(ask, how);
        }
    }

    pub(crate) fn asks_again_if_this_repair_is_lost(&self) -> bool {
        self.lost_repairs
            .as_ref()
            .is_some_and(|lost| self.asks_again_after(lost.len() + 1))
    }

    pub(crate) fn with_the_repairs_lost_before(&self, how: &str) -> String {
        let mut lost = self.lost_repairs.clone().unwrap_or_default();
        lost.push(how.to_owned());
        lost_in_words(&lost)
    }

    fn asks_again_after(&self, losses: usize) -> bool {
        self.fence == Fence::Claim && self.taken_by.is_none() && losses <= REPAIRS_ASKED_AGAIN
    }

    fn last_session_was_stopped(&self) -> Result<bool, Error> {
        let conn = self.store.sql()?;
        let job: Option<i64> = conn
            .query_row(
                "SELECT json_extract(result, '$.job') FROM effect
                 WHERE unit = ?1 AND attempt = ?2 AND seq < ?3 AND kind = ?4
                 ORDER BY seq DESC LIMIT 1",
                params![self.unit.id.0, self.attempt, self.next_seq, SESSION_STEP],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let Some(id) = job.map(JobId) else {
            return Ok(false);
        };
        Ok(
            was_stopped(&jobs::load_job(conn, id)?)
                && jobs::stopped_past_limit(conn, id)?.is_none(),
        )
    }

    fn pause_after_a_lost_repair(&mut self, lost: &RepairPauseInput<'_>) -> Result<(), Stop> {
        let pause: SignedDuration =
            check_pause_after(u32::try_from(lost.tries).unwrap_or(u32::MAX));
        self.step(REPAIR_PAUSE_STEP, lost, |cx, in_flight| {
            tracing::warn!(
                name: "pull_request.repair_asked_again",
                unit = cx.unit.id.0,
                attempt = cx.attempt,
                tries = lost.tries,
                why = lost.why,
                pause = %format!("{pause:#}"),
                resuming = in_flight.resuming,
                "pull_request.repair_asked_again"
            );
            cx.sit_out(pause, in_flight)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::lost_in_words;

    #[test]
    fn a_single_loss_keeps_its_words_and_more_are_told_apart() {
        let lost = ["exit code 1", "lost: vanished"].map(String::from);
        assert_eq!(lost_in_words(&lost[..1]), "exit code 1");
        assert_eq!(
            lost_in_words(&lost),
            "in each of 2 tries; try 1: exit code 1; try 2: lost: vanished"
        );
    }
}
