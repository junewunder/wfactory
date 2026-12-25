use jiff::Timestamp;
use lane::LanderOf;
use serde::Serialize;
use store::Store;
use tracker::{Run, Runs, ScopeSeats, UnitId};

use super::{Landers, clock_time, units};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct NoLander {
    pub scope: Option<String>,
    pub units: Vec<UnitId>,
    pub since: Timestamp,
    pub left_down: Option<String>,
    #[serde(skip)]
    branch: String,
}

impl NoLander {
    pub(super) fn waiting(&self) -> String {
        let scope = self
            .scope
            .as_ref()
            .map(|scope| format!(" in scope {scope}"))
            .unwrap_or_default();
        let count = u32::try_from(self.units.len()).unwrap_or(u32::MAX);
        format!("{} to land on {}{scope}", units(count), self.branch)
    }

    pub(super) fn what_to_do(&self) -> String {
        let scope = self
            .scope
            .as_ref()
            .map(|scope| format!(" --scope {scope}"))
            .unwrap_or_default();
        match &self.left_down {
            Some(why) => format!(
                "The run's lander was left down: {why}. Run `lander{scope}`, or `up` to have the run start its lander again."
            ),
            None => format!(
                "Run `lander{scope}`, or `up --lanes 1` for a run that keeps a lander beside its lanes."
            ),
        }
    }

    pub(super) fn says(&self) -> String {
        format!(
            "{} since {}, and no lander runs to land {}. {}",
            self.waiting(),
            clock_time(self.since),
            if self.units.len() == 1 { "it" } else { "them" },
            self.what_to_do()
        )
    }
}

fn seen(store: &Store, branch: &str, of: &LanderOf) -> bool {
    lane::sees_a_lander(store.state_dir(), branch, of.scope()).unwrap_or_else(|error| {
        tracing::warn!(
            name: "status.lander_unread",
            branch,
            scope = of.scope(),
            why = %error,
            "status.lander_unread"
        );
        true
    })
}

fn seat(store: &mut Store, of: &LanderOf) -> anyhow::Result<Option<u32>> {
    Ok(match of {
        LanderOf::Branch | LanderOf::SharedScope => Some(tracker::LANDER_SEAT),
        LanderOf::UnitScope(scope) => ScopeSeats::new(store).seat_in(scope)?,
    })
}

pub(super) fn no_landers(
    store: &mut Store,
    landers: &Landers<'_>,
    run: Option<&Run>,
) -> anyhow::Result<Vec<NoLander>> {
    let mut waiting: Vec<(LanderOf, NoLander)> = Vec::new();
    for handed in tracker::handed_to_a_lander(store.sql()?)? {
        let of = LanderOf::taking(landers.scopes, handed.scope.as_deref());
        match waiting.iter_mut().find(|(other, _)| *other == of) {
            Some((_, line)) => line.units.push(handed.unit),
            None => {
                let line = NoLander {
                    scope: of.scope().map(String::from),
                    units: vec![handed.unit],
                    since: handed.handed_at,
                    left_down: None,
                    branch: landers.branch.to_owned(),
                };
                waiting.push((of, line));
            }
        }
    }
    let mut lines = Vec::new();
    for (of, mut line) in waiting {
        if let Some(run) = run {
            let Some(down) = seat(store, &of)?.and_then(|seat| run.left_down.get(&seat)) else {
                continue;
            };
            line.left_down = Some(down.why.clone());
        }
        if !seen(store, landers.branch, &of) {
            lines.push(line);
        }
    }
    Ok(lines)
}

pub fn no_lander_for(
    store: &mut Store,
    landers: &Landers<'_>,
    unit: UnitId,
) -> anyhow::Result<Option<String>> {
    let run = Runs::new(store).open_run()?;
    Ok(no_landers(store, landers, run.as_ref())?
        .iter()
        .find(|line| line.units.contains(&unit))
        .map(NoLander::says))
}
