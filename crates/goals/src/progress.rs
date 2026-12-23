use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use wf::{Holds, UnitId};

use crate::work::UnitWork;

const TRACKING: &str = "refs/remotes/";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "fact", rename_all = "snake_case")]
pub enum Fact<T> {
    Known(T),
    None,
    Unknown { why: String },
}

impl<T> Fact<T> {
    pub(crate) fn why_unknown(&self) -> Option<&str> {
        match self {
            Fact::Unknown { why } => Some(why),
            Fact::Known(_) | Fact::None => None,
        }
    }

    pub(crate) fn map<U>(
        self,
        known: impl FnOnce(T) -> U,
        spelled: impl FnOnce(String) -> String,
    ) -> Fact<U> {
        match self {
            Fact::Known(fact) => Fact::Known(known(fact)),
            Fact::None => Fact::None,
            Fact::Unknown { why } => Fact::Unknown { why: spelled(why) },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Demonstrated {
    pub commit: String,
    pub check: String,
    pub unit: UnitId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Landed {
    pub commit: String,
    pub branch: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Furthest {
    Proposed,
    Demonstrated,
    Landed,
    Active,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Proposed {
    pub issue: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub state: Furthest,
    pub proposed: Proposed,
    pub demonstrated: Fact<Demonstrated>,
    pub landed: Fact<Landed>,
    pub active: Option<Holds>,
}

pub struct Sources<'a> {
    pub demonstrated: &'a dyn Fn(UnitId) -> Fact<Demonstrated>,
    pub landed: &'a dyn Fn(&str) -> Fact<Landed>,
    pub active: &'a dyn Fn(&str) -> Holds,
}

pub fn landed_on(checkout: &Path, tracking: &str, commit: &str) -> Fact<Landed> {
    let branch = tracking.strip_prefix(TRACKING).unwrap_or(tracking);
    let unknown = |why: String| Fact::Unknown { why };
    let compared = Command::new("git")
        .args(["merge-base", "--is-ancestor", commit, tracking])
        .current_dir(checkout)
        .output();
    match compared {
        Err(error) => unknown(format!("cannot run git in {}: {error}", checkout.display())),
        Ok(ran) => match ran.status.code() {
            Some(0) => Fact::Known(Landed {
                commit: commit.to_owned(),
                branch: branch.to_owned(),
            }),
            Some(1) => unknown(format!(
                "{branch} in {} does not hold {commit}: run git fetch",
                checkout.display()
            )),
            _ => unknown(format!(
                "git could not look for {commit} on {branch} in {}: {}: run git fetch",
                checkout.display(),
                String::from_utf8_lossy(&ran.stderr).trim()
            )),
        },
    }
}

pub(crate) fn furthest(
    demonstrated: &Fact<Demonstrated>,
    landed: &Fact<Landed>,
    active: Option<&Holds>,
) -> Furthest {
    match (active, landed, demonstrated) {
        (Some(Holds::Held), _, _) => Furthest::Active,
        (Some(Holds::CannotTell { .. }), _, _) | (_, Fact::Unknown { .. }, _) => Furthest::Unknown,
        (_, Fact::Known(_), _) => Furthest::Landed,
        (_, Fact::None, Fact::Known(_)) => Furthest::Demonstrated,
        (_, Fact::None, Fact::None) => Furthest::Proposed,
        (_, Fact::None, Fact::Unknown { .. }) => Furthest::Unknown,
    }
}

pub(crate) fn last_landed(units: &[UnitWork]) -> Option<(&UnitWork, &str)> {
    units
        .iter()
        .rev()
        .find_map(|unit| Some((unit, unit.landed_commit.as_deref()?)))
}

fn latest_demonstrated(units: &[UnitWork], sources: &Sources<'_>) -> Fact<Demonstrated> {
    let mut latest = Fact::None;
    for unit in units.iter().rev() {
        match (sources.demonstrated)(unit.unit) {
            Fact::Known(passed) => return Fact::Known(passed),
            Fact::Unknown { why } if latest == Fact::None => latest = Fact::Unknown { why },
            Fact::Unknown { .. } | Fact::None => {}
        }
    }
    latest
}

impl Progress {
    pub(crate) fn of(issue: &str, units: &[UnitWork], sources: &Sources<'_>) -> Progress {
        let (demonstrated, landed, active) = match last_landed(units) {
            Some((unit, commit)) => (
                (sources.demonstrated)(unit.unit),
                (sources.landed)(commit),
                Some((sources.active)(commit)),
            ),
            None => (latest_demonstrated(units, sources), Fact::None, None),
        };
        Progress {
            state: furthest(&demonstrated, &landed, active.as_ref()),
            proposed: Proposed {
                issue: issue.to_owned(),
            },
            demonstrated,
            landed,
            active,
        }
    }

    pub(crate) fn words(&self) -> String {
        let demonstrated = match &self.demonstrated {
            Fact::Known(passed) => format!(
                "{} passed on {} (unit {})",
                passed.check, passed.commit, passed.unit
            ),
            Fact::None => String::from("no gate check passed on its work"),
            Fact::Unknown { why } => format!("cannot tell whether a gate check passed: {why}"),
        };
        let landed = match &self.landed {
            Fact::Known(landed) => Some(format!("{} is on {}", landed.commit, landed.branch)),
            Fact::None => None,
            Fact::Unknown { why } => Some(format!(
                "cannot tell whether it is on the default branch: {why}"
            )),
        };
        let active = self.active.as_ref().map(|active| match active {
            Holds::Held => String::from("the open run's copy holds it"),
            Holds::NotHeld => String::from(
                "the open run's copy does not hold it: run up from a build that does to move the run",
            ),
            Holds::CannotTell { why } => {
                format!("cannot tell whether the open run's copy holds it: {why}")
            }
        });
        let state = match self.state {
            Furthest::Proposed => {
                return format!(
                    "Proposed: {}; no gate pass or landing of its work is on record here",
                    self.proposed.issue
                );
            }
            Furthest::Demonstrated => "Demonstrated",
            Furthest::Landed => "Landed",
            Furthest::Active => "Active",
            Furthest::Unknown => "Unknown",
        };
        let evidence: Vec<String> = landed
            .into_iter()
            .chain(active)
            .chain([demonstrated])
            .collect();
        format!("{state}: {}", evidence.join("; "))
    }
}
