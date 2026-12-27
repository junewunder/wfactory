use jiff::Timestamp;
use machines::unit::State;
use rusqlite::params;
use store::Store;
use tracker::{
    On, PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP, PULL_REQUEST_SYNC_STEP, Stands, Unit,
};

use crate::Error;
use crate::pull_request::{
    OWNER_PR_PROBE, PR_PROBE, PULL_REQUEST_PUSH_STEP, PrSaid, STACK_LANDER_PR_PROBE,
};
use crate::unlanded::{said_in, time};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItsPullRequest {
    pub number: u32,
    pub stands: PullRequestStands,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestStands {
    WaitsToLand { since: Timestamp },
    Merged { commit: String },
    Closed,
    SentBack,
}

struct Step {
    effect: i64,
    kind: String,
    ended_at: Option<i64>,
    number: Option<u32>,
    commit: Option<String>,
}

const STEPS_OF_ITS_PULL_REQUEST: &str = "
    SELECT id, kind, iif(result IS NULL, NULL, ended_at),
        json_extract(result, '$.number'), json_extract(input, '$.commit')
    FROM effect
    WHERE unit = ?1 AND attempt = ?2 AND kind IN (?3, ?4, ?5, ?6)
    ORDER BY seq";

pub fn its_pull_request(
    store: &Store,
    unit: &Unit,
    now: Timestamp,
) -> Result<Option<ItsPullRequest>, Error> {
    if !machines::unit::is_held(unit.state) && unit.state != State::Waiting {
        return Ok(None);
    }
    let conn = store.sql()?;
    let steps: Vec<Step> = conn
        .prepare(STEPS_OF_ITS_PULL_REQUEST)?
        .query_map(
            params![
                unit.id.0,
                unit.attempt,
                PULL_REQUEST_STEP,
                PULL_REQUEST_SYNC_STEP,
                PULL_REQUEST_PUSH_STEP,
                PULL_REQUEST_LANDED_STEP,
            ],
            |row| {
                Ok(Step {
                    effect: row.get(0)?,
                    kind: row.get(1)?,
                    ended_at: row.get(2)?,
                    number: row.get(3)?,
                    commit: row.get(4)?,
                })
            },
        )?
        .collect::<Result<_, _>>()?;
    let mut opened = None;
    let mut ready_since = None;
    for step in steps {
        match (step.kind.as_str(), step.ended_at) {
            (PULL_REQUEST_STEP, Some(ended_at)) => {
                opened = step.number;
                ready_since = Some(time(step.effect, "ended_at", ended_at)?);
            }
            (PULL_REQUEST_SYNC_STEP, _) => ready_since = None,
            (PULL_REQUEST_PUSH_STEP, Some(ended_at)) if ready_since.is_none() => {
                ready_since = Some(time(step.effect, "ended_at", ended_at)?);
            }
            (PULL_REQUEST_LANDED_STEP, _) => {
                if let (Some(number), Some(commit)) = (opened, step.commit) {
                    let stands = PullRequestStands::Merged { commit };
                    return Ok(Some(ItsPullRequest { number, stands }));
                }
            }
            _ => {}
        }
    }
    let (Some(number), Some(since)) = (opened, ready_since) else {
        return Ok(None);
    };
    let waiting = tracker::wait_of(conn, unit.id, now)?;
    let asked = waiting
        .iter()
        .flat_map(|waiting| &waiting.things)
        .find(|thing| matches!(&thing.on, On::Probe { name, .. } if is_of_a_pull_request(name)));
    if asked.is_none() && unit.state == State::Waiting {
        return Ok(None);
    }
    let said = match asked.map(|thing| &thing.stands) {
        Some(Stands::ProbeMet { detail }) => said_in(unit.id, detail),
        _ => None,
    };
    let stands = match said {
        None
        | Some(
            PrSaid::ChecksPassed
            | PrSaid::QueueEntry { .. }
            | PrSaid::QueueRemoved { .. }
            | PrSaid::Moved { .. },
        ) => PullRequestStands::WaitsToLand { since },
        Some(PrSaid::Merged { commit }) => PullRequestStands::Merged { commit },
        Some(PrSaid::Closed { .. }) => PullRequestStands::Closed,
        Some(
            PrSaid::Conflicts { .. }
            | PrSaid::QueueChecksFailed { .. }
            | PrSaid::ChecksFailed { .. }
            | PrSaid::ChangesRequested { .. }
            | PrSaid::Remarks { .. }
            | PrSaid::HoldsLostCommits,
        ) => PullRequestStands::SentBack,
    };
    Ok(Some(ItsPullRequest { number, stands }))
}

pub(crate) fn is_of_a_pull_request(probe: &str) -> bool {
    [PR_PROBE, OWNER_PR_PROBE, STACK_LANDER_PR_PROBE].contains(&probe)
}
