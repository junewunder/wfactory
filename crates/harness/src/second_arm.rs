mod after_landing;
pub mod compare;
mod journal;
mod share;

use std::path::Path;

use serde::{Deserialize, Serialize};
use store::Store;
use wf::anyhow::Result;
use wf::{Cx, Factory, Stop, Unit, UnitId, Workspace};

use crate::arm::{self, Arm, CURRENT, UnknownArm};
use crate::chosen_tests::{self, ChosenTests};
use crate::trial;

pub use crate::second_arm::journal::units_picked_for;
#[cfg(test)]
pub use crate::second_arm::share::{ENOUGH, Records};
pub use crate::second_arm::share::{LEAST, MOST};

pub const NAME: &str = "WFACTORY_SECOND_ARM";
pub const SHARE: &str = "WFACTORY_SECOND_ARM_SHARE";
pub const OBSERVED: &str = "picked_arm";
pub const WITHOUT_RULES_AND_FIRST_INPUTS: &str = "current+no-first-inputs+no-rules";
const DEFAULT_SHARE: u8 = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondArm {
    name: String,
    share: u8,
}

impl SecondArm {
    pub fn from_env() -> Result<Option<SecondArm>, String> {
        SecondArm::read(|name| {
            std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
        })
    }

    pub fn read(var: impl Fn(&str) -> Option<String>) -> Result<Option<SecondArm>, String> {
        let share = var(SHARE);
        let Some(name) = var(NAME) else {
            return match share {
                None => Ok(None),
                Some(_) => Err(format!(
                    "{SHARE} is set without {NAME}: set {NAME} to the arm that works this share of the issues, or unset {SHARE}"
                )),
            };
        };
        let second = arm::named(Some(name.clone())).map_err(|unknown| {
            format!("{NAME} names no arm: {unknown}. Unset it to work every issue under {CURRENT}")
        })?;
        if second.plan_first.is_some() {
            return Err(format!(
                "{NAME} is {name:?}, and {}. Name another arm",
                trial::only_a_trial_takes_a_plan(&second)
            ));
        }
        let setting = ChosenTests::read(var(chosen_tests::SETTING).as_deref())?;
        let as_set = |arm: &Arm| arm.or_checked_by(setting.of_a_unit_of_no_half());
        if let Ok(current) = arm::named(None)
            && as_set(&current)
                .parts_that_differ(&as_set(&second))
                .is_empty()
        {
            return Err(format!(
                "{NAME} is {name:?}, which gives a session what {CURRENT} does, so nothing would be compared: name an arm that differs from it, or unset {NAME}"
            ));
        }
        let share = match share {
            None => DEFAULT_SHARE,
            Some(share) => share
                .parse()
                .ok()
                .filter(|percent| (LEAST..=MOST).contains(percent))
                .ok_or_else(|| {
                    format!(
                        "{SHARE} is {share:?}: set it to a whole number from {LEAST} to {MOST}, the percentage of issues worked under {name}, or unset {NAME} to work every issue under {CURRENT}"
                    )
                })?,
        };
        Ok(Some(SecondArm { name, share }))
    }

    pub fn register(&self, factory: Factory) -> Factory {
        factory
            .env(NAME, &self.name)
            .env(SHARE, &self.share.to_string())
    }

    pub fn beside(self, chosen_tests: ChosenTests, unit: UnitId) -> Option<Compared> {
        let place = chosen_tests.place_in_another_comparison(unit)?;
        Some(Compared {
            second: self,
            place,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compared {
    second: SecondArm,
    place: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picked {
    pub arm: String,
    pub second: String,
    pub share_set: u8,
    pub share: u8,
}

impl Picked {
    fn arm(&self) -> Result<Arm, UnknownArm> {
        arm::named(Some(self.arm.clone()))
    }
}

pub fn arm_for(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    compared: Option<&Compared>,
) -> Result<Result<Arm, UnknownArm>, Stop> {
    let Some(picked) = picked_for(cx, workspace, compared)? else {
        return Ok(arm::named(None));
    };
    let arm = picked.arm();
    log_picked(cx.unit(), cx.attempt(), &picked, arm.as_ref().err());
    Ok(arm.or_else(|_| arm::named(None)))
}

fn picked_for(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    compared: Option<&Compared>,
) -> Result<Option<Picked>, Stop> {
    let (unit, attempt) = (cx.unit(), cx.attempt());
    let unread = |error: wf::anyhow::Error| Stop::ObserveFailed {
        name: OBSERVED.to_owned(),
        why: format!("{error:#}"),
    };
    let journal = cx.store_to_read().map_err(|error| unread(error.into()))?;
    let began =
        in_a_snapshot(&journal, |conn| journal::began(conn, unit, attempt)).map_err(unread)?;
    if !began.picks(compared.is_some()) {
        return Ok(None);
    }
    cx.observe(workspace, OBSERVED, |_| {
        in_a_snapshot(&journal, |conn| pick(conn, unit, compared))
            .map_err(|error| format!("{error:#}"))
    })
}

fn pick(
    conn: &rusqlite::Connection,
    unit: UnitId,
    compared: Option<&Compared>,
) -> Result<Option<Picked>> {
    if let Some(kept) = journal::picked(conn, unit)? {
        return Ok(Some(kept));
    }
    let Some(Compared { second, place }) = compared else {
        return Ok(None);
    };
    let share = share::now(second.share, journal::records(conn, second)?);
    let arm = if share::takes(share.percent, *place) {
        second.name.clone()
    } else {
        CURRENT.to_owned()
    };
    Ok(Some(Picked {
        arm,
        second: second.name.clone(),
        share_set: second.share,
        share: share.percent,
    }))
}

fn log_picked(unit: UnitId, attempt: u32, picked: &Picked, unknown: Option<&UnknownArm>) {
    let worked_under = if unknown.is_some() {
        CURRENT
    } else {
        &picked.arm
    };
    tracing::info!(
        name: "arm.picked",
        unit = unit.0,
        attempt,
        arm = worked_under,
        picked = picked.arm,
        second = picked.second,
        share_set = picked.share_set,
        share = picked.share,
        unknown = unknown.map(ToString::to_string),
        "arm.picked"
    );
}

pub fn arm_of(state_dir: &Path, unit: &Unit) -> Result<Result<Arm, UnknownArm>, wf::anyhow::Error> {
    if let Some(named) = arm::named_by(unit)?.transpose() {
        return Ok(named);
    }
    let picked = with_journal(state_dir, |conn| journal::picked(conn, unit.id))?;
    Ok(match picked.map(|picked| picked.arm()) {
        Some(Ok(arm)) => Ok(arm),
        Some(Err(_)) | None => arm::named(None),
    })
}

fn with_journal<T>(
    state_dir: &Path,
    read: impl FnOnce(&rusqlite::Connection) -> Result<T>,
) -> Result<T> {
    let store = Store::open_to_read(&state_dir.join(wf::DATABASE_FILE))?;
    in_a_snapshot(store.sql()?, read)
}

fn in_a_snapshot<T>(
    conn: &rusqlite::Connection,
    read: impl FnOnce(&rusqlite::Connection) -> Result<T>,
) -> Result<T> {
    let snapshot = conn.unchecked_transaction()?;
    read(&snapshot)
}

#[cfg(test)]
pub mod tests;
