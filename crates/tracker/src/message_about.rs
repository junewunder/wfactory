use jiff::Timestamp;
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::{Cursor, Error, NewsItem, NewsKind, QuestionId, QuestionRef, RunId, UnitId};

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct About {
    told_up_to: i64,
    at: i64,
    pub(crate) question: Option<i64>,
    units: Vec<i64>,
    pub(crate) run: Option<RunId>,
    commit: Option<String>,
    pull_requests: Vec<u64>,
    planned_command: Option<i64>,
    #[serde(default)]
    keeper: Option<String>,
}

impl About {
    pub(crate) fn of(item: &NewsItem, question: Option<QuestionId>, cursor: Cursor) -> About {
        let stuck_together = item.units.iter().flatten().map(|stuck| stuck.unit);
        About {
            told_up_to: cursor.transition,
            at: item.at.as_millisecond(),
            question: question.map(|question| question.0),
            units: item
                .unit
                .into_iter()
                .chain(stuck_together)
                .map(|unit| unit.0)
                .collect(),
            run: item.run,
            commit: item.commit.clone(),
            pull_requests: item.pull_requests.clone().unwrap_or_default(),
            planned_command: item.planned_command,
            keeper: item.keeper.clone(),
        }
    }

    pub(crate) fn still_stuck(&self, conn: &Connection) -> Result<Vec<UnitId>, Error> {
        let mut still = Vec::new();
        for unit in &self.units {
            let as_it_was_told: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM unit WHERE id = ?1 AND state = ?2)
                   AND NOT EXISTS (SELECT 1 FROM transition
                     WHERE machine = ?3 AND subject = ?1 AND event = ?4 AND id > ?5)",
                params![
                    unit,
                    State::Stuck.to_string(),
                    State::NAME,
                    Event::Escalate.to_string(),
                    self.told_up_to
                ],
                |row| row.get(0),
            )?;
            if as_it_was_told {
                still.push(UnitId(*unit));
            }
        }
        Ok(still)
    }

    pub(crate) fn was_settled(
        &self,
        conn: &Connection,
        kind: NewsKind,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let up_to = self.told_up_to;
        Ok(match kind {
            NewsKind::QuestionAsked => match self.question {
                Some(id) => crate::load_question(conn, &QuestionRef::Id(QuestionId(id)))?
                    .resolution
                    .is_some(),
                None => false,
            },
            NewsKind::UnitStuck | NewsKind::StuckAgain => self.still_stuck(conn)?.is_empty(),
            NewsKind::BranchBroken => !crate::broken_branch(conn)?
                .iter()
                .any(|broken| Some(&broken.commit) == self.commit.as_ref()),
            NewsKind::LaneLeftDown => !conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM lane_left_down WHERE run = ?1 AND at = ?2)",
                params![self.run.map(|run| run.0), self.at],
                |row| row.get(0),
            )?,
            NewsKind::LandingStalled => !crate::landing_watch::stalls_not_over(conn, 0, up_to)?
                .iter()
                .any(|stall| Some(stall.run) == self.run),
            NewsKind::StackCheckFailed => {
                crate::failed_stacks::failure_was_settled(conn, &self.pull_requests, up_to)?
            }
            NewsKind::HeldLong => !crate::held_watch::holds_told(conn, 0, up_to)?
                .iter()
                .any(|hold| self.units.contains(&hold.unit.0)),
            NewsKind::AllWaitOnTheOperator => {
                let as_of_now = Cursor::now(conn, Cursor::START, now)?;
                crate::news::all_wait_on_the_owner(conn, as_of_now, now, false)?.is_none()
            }
            NewsKind::WaitingOnPeople => match (self.question, self.units.first()) {
                (Some(id), _) => crate::load_question(conn, &QuestionRef::Id(QuestionId(id)))?
                    .resolution
                    .is_some(),
                (_, Some(unit)) => {
                    let unit = crate::load(conn, UnitId(*unit))?;
                    unit.state != State::Waiting
                        || crate::wait_of(conn, unit.id, now)?
                            .as_ref()
                            .and_then(crate::news::wake_at)
                            .is_none_or(|at| at.as_millisecond() != self.at)
                }
                _ => false,
            },
            NewsKind::PlannedCommandFailed | NewsKind::PlannedCommandMissed => {
                !crate::planned_commands::went_wrong(conn, 0, up_to)?
                    .iter()
                    .any(|wrong| Some(wrong.command.id) == self.planned_command)
            }
            NewsKind::KeeperFailing => !crate::keeper_watch::keepers_still_failing(conn, 0, up_to)?
                .iter()
                .any(|failure| Some(&failure.keeper) == self.keeper.as_ref()),
            NewsKind::ServiceManagerSlow => {
                crate::manager_watch::manager_still_slow(conn, 0, up_to)?.is_empty()
            }
            NewsKind::RunEnded
            | NewsKind::BranchOverBudget
            | NewsKind::ConflictsAgain
            | NewsKind::Landed
            | NewsKind::Finished
            | NewsKind::Refused
            | NewsKind::HandedBack
            | NewsKind::BranchMended
            | NewsKind::UsageLimit
            | NewsKind::LongWait
            | NewsKind::UsagePause
            | NewsKind::SignInRefused
            | NewsKind::RequeueWorked
            | NewsKind::FlakyTest
            | NewsKind::FolderWait => false,
        })
    }
}
