use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::company_wait::{Event, State};
use machines::unit::State as UnitState;
use machines::{Illegal, Machine, step};
use os::Os;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use store::Store;
use tracker::{CheckVerdict, On, PULL_REQUEST_LANDED_STEP, Tracker, UnitId};

use crate::git::Git;
use crate::since_pass::{StackGateRun, stack_gate_runs};
use crate::usage::{read_kept, write_kept};
use crate::{DEFAULT_GIT_LIMIT, Error, StackChecks, ToGate, held_by_a_session};

pub const COMPANY_WAIT_FILE: &str = "company-wait.json";
pub const A_SETTLING_IS_WAITED_FOR: SignedDuration = SignedDuration::from_mins(5);
const COMMITS_LOOKED_BACK: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitsForCompany {
    pub pull_request: u64,
    pub since: Timestamp,
    pub until: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitsForSettling {
    pub pull_request: u64,
    pub since: Timestamp,
    pub until: Timestamp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CompanyWait {
    alone: Option<WaitsForCompany>,
    #[serde(default)]
    settling: Option<WaitsForSettling>,
}

fn file(state_dir: &Path) -> PathBuf {
    state_dir.join(COMPANY_WAIT_FILE)
}

pub fn waits_for_company(state_dir: &Path, now: Timestamp) -> Option<WaitsForCompany> {
    CompanyWait::kept(state_dir)
        .alone
        .filter(|alone| now < alone.until)
}

pub fn waits_for_settling(state_dir: &Path, now: Timestamp) -> Option<WaitsForSettling> {
    CompanyWait::kept(state_dir)
        .settling
        .filter(|settling| now < settling.until)
}

impl CompanyWait {
    pub(crate) fn kept(state_dir: &Path) -> CompanyWait {
        read_kept(&file(state_dir))
    }

    fn state(&self) -> State {
        match (&self.settling, &self.alone) {
            (Some(_), _) => State::WaitsForSettling,
            (None, Some(_)) => State::Waits,
            (None, None) => State::INITIAL,
        }
    }

    pub(crate) fn waits(&mut self, alone: &WaitsForCompany, state_dir: &Path) {
        if self.alone.as_ref() != Some(alone) {
            let waits = CompanyWait {
                alone: Some(alone.clone()),
                settling: None,
            };
            self.moved(Event::WaitAlone, waits, state_dir);
        }
    }

    pub(crate) fn waits_for_settling(&mut self, settling: &WaitsForSettling, state_dir: &Path) {
        if self.settling.as_ref() != Some(settling) {
            let waits = CompanyWait {
                alone: None,
                settling: Some(settling.clone()),
            };
            self.moved(Event::WaitForSettling, waits, state_dir);
        }
    }

    pub(crate) fn over(&mut self, state_dir: &Path) {
        self.ended_by(Event::Over, state_dir);
    }

    pub(crate) fn lander_ended(&mut self, state_dir: &Path) {
        self.ended_by(Event::LanderEnded, state_dir);
    }

    fn ended_by(&mut self, event: Event, state_dir: &Path) {
        if self.state() != State::INITIAL {
            self.moved(event, CompanyWait::default(), state_dir);
        }
    }

    fn waits_with(&self) -> Option<(u64, Timestamp, Timestamp)> {
        let settling = self.settling.as_ref();
        let settling = settling.map(|of| (of.pull_request, of.since, of.until));
        let alone = self.alone.as_ref();
        settling.or(alone.map(|of| (of.pull_request, of.since, of.until)))
    }

    fn moved(&mut self, event: Event, waits: CompanyWait, state_dir: &Path) {
        let from = self.state();
        let to: Result<State, Illegal> = step(from, event);
        let to = match to {
            Ok(to) => to,
            Err(illegal) => {
                tracing::warn!(name: "company_wait.illegal", why = %illegal, "company_wait.illegal");
                return;
            }
        };
        let of = waits.waits_with().or(self.waits_with());
        tracing::info!(
            name: "company_wait.moved",
            machine = State::NAME,
            from = %from,
            event = %event,
            to = %to,
            pull_request = of.map(|(pull_request, ..)| pull_request),
            since = of.map(|(_, since, _)| since.to_string()),
            until = of.map(|(.., until)| until.to_string()),
            "company_wait.moved"
        );
        *self = waits;
        if let Err(error) = write_kept(&file(state_dir), self) {
            tracing::warn!(name: "company_wait.not_kept", why = %error, "company_wait.not_kept");
        }
    }
}

pub struct LoneChange<'a> {
    pub gate: ToGate<'a>,
    pub branch: &'a str,
    pub base: &'a str,
    pub unfinished_branches: &'a BTreeSet<String>,
}

pub fn landing_limit(a_finished_change_waits: Option<SignedDuration>) -> SignedDuration {
    crate::LANDING_LIMIT.saturating_add(a_finished_change_waits.unwrap_or_default())
}

pub fn company_may_come(
    store: &mut Store,
    alone: &LoneChange<'_>,
    now: Timestamp,
) -> Result<bool, Error> {
    let owners = tracker::branch_owners(store.sql()?)?;
    let itself = owners.get(alone.branch);
    let units = Tracker::new(store).list(None)?;
    for unit in &units {
        if Some(&unit.id) == itself {
            continue;
        }
        let in_work = match unit.state {
            UnitState::Claimed => {
                let by_a_lane = unit
                    .holder
                    .as_deref()
                    .is_some_and(|holder| !held_by_a_session(holder));
                by_a_lane && !landed_already(store, unit.id, unit.attempt)?
            }
            UnitState::Waiting => {
                tracker::wait_of(store.sql()?, unit.id, now)?.is_some_and(|wait| {
                    wait.things
                        .iter()
                        .any(|thing| matches!(thing.on, On::Job(_)))
                })
            }
            _ => false,
        };
        if in_work {
            return Ok(true);
        }
    }
    for branch in alone.unfinished_branches {
        let worked_on_here = owners.get(branch).is_some_and(|owner| {
            let mut units = units.iter();
            units.any(|unit| unit.id == *owner && unit.attempt > 0)
        });
        if !worked_on_here {
            return Ok(true);
        }
    }
    Ok(false)
}

fn landed_already(store: &Store, unit: UnitId, attempt: u32) -> Result<bool, Error> {
    Ok(store
        .sql()?
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM effect
             WHERE unit = ?1 AND attempt = ?2 AND kind = ?3 AND result IS NOT NULL)",
        )?
        .query_row(params![unit.0, attempt, PULL_REQUEST_LANDED_STEP], |row| {
            row.get(0)
        })?)
}

pub fn branch_is_broken(
    store: &mut Store,
    os: &dyn Os,
    checks: &StackChecks<'_>,
    alone: &LoneChange<'_>,
) -> Result<bool, Error> {
    let looks_back = COMMITS_LOOKED_BACK.to_string();
    let listed = Git::limited_to(DEFAULT_GIT_LIMIT).run(
        alone.gate.tree,
        &[
            "rev-list",
            "--first-parent",
            "--max-count",
            &looks_back,
            alone.base,
        ],
    )?;
    let on_the_branch: BTreeSet<&str> = listed.lines().collect();
    let mut newest = |gate| -> Result<Option<StackGateRun>, Error> {
        Ok(stack_gate_runs(store, os, gate)?
            .into_iter()
            .filter(|run| on_the_branch.contains(run.commit.as_str()))
            .max_by_key(|run| (run.at, run.job)))
    };
    let full = newest(checks.full)?;
    let quick = checks.quick.map(&mut newest).transpose()?.flatten();
    let passed_at = full
        .as_ref()
        .filter(|run| run.verdict == CheckVerdict::Pass)
        .map(|run| run.at);
    let fails = |run: &StackGateRun| {
        run.verdict == CheckVerdict::Fail && passed_at.is_none_or(|passed_at| run.at > passed_at)
    };
    if full.iter().chain(&quick).any(fails) {
        return Ok(true);
    }
    Ok(tracker::broken_branch(store.sql()?)?
        .iter()
        .any(|broken| passed_at.is_none_or(|passed_at| broken.since > passed_at)))
}
