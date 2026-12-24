use serde::Serialize;
use tracker::{Exemption, Tracker, UnitId};

use crate::cli::Exempted;
use crate::commands::Call;
use crate::output::Render;

pub(super) fn exempt(which: &Exempted, call: Call<'_>) -> anyhow::Result<()> {
    let key = call.key_of(which)?;
    let exemption = call.acting_tracker(|tracker| tracker.exempt(&key, call.now))?;
    call.out.show(&NowExempt(exemption))
}

pub(super) fn unexempt(which: &Exempted, call: Call<'_>) -> anyhow::Result<()> {
    let key = call.key_of(which)?;
    let exemption = call.acting_tracker(|tracker| tracker.unexempt(&key, call.now))?;
    call.out.show(&NoLongerExempt(exemption))
}

impl Call<'_> {
    fn key_of(self, which: &Exempted) -> anyhow::Result<String> {
        match which {
            Exempted::Unit(id) => {
                let unit = self.tracker(|tracker: &mut Tracker<'_>| {
                    tracker.show(UnitId(*id)).map(|(unit, _)| unit)
                })?;
                unit.key
                    .filter(|key| lane::issue_of_key(key).is_some())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "{:?} (unit {id}) is no GitHub issue's unit, and a factory's hold keeps back only issues",
                            unit.title
                        )
                    })
            }
            Exempted::Issue(asked) => self.listed_as(asked),
        }
    }

    fn listed_as(self, asked: &lane::IssueRef) -> anyhow::Result<String> {
        let Some(root) = crate::logging::git_toplevel() else {
            return Ok(asked.key());
        };
        let repos: Vec<String> = self
            .factory
            .lane_kinds
            .iter()
            .filter_map(lane::LaneKind::issue_queue)
            .filter_map(|queue| (queue.repository)(&root).ok())
            .collect();
        match repos
            .iter()
            .find(|repo| repo.eq_ignore_ascii_case(&asked.repo))
        {
            Some(repo) => Ok(crate::issue_key(repo, asked.number)),
            None if repos.is_empty() => Ok(asked.key()),
            None => anyhow::bail!(
                "no lane of this factory takes issues of {}: they come from {}",
                asked.repo,
                repos.join(", ")
            ),
        }
    }
}

fn named(exemption: &Exemption) -> String {
    match (&exemption.title, exemption.unit) {
        (Some(title), Some(unit)) => format!("{title:?} (unit {unit}, {})", exemption.key),
        _ => format!("{}, which has no unit yet,", exemption.key),
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct NowExempt(Exemption);

impl Render for NowExempt {
    fn human(&self) -> String {
        format!(
            "{} is exempt from the factory's hold: lanes take it by its priority, until it is done or `tracker unexempt` takes this back",
            named(&self.0)
        )
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct NoLongerExempt(Exemption);

impl Render for NoLongerExempt {
    fn human(&self) -> String {
        format!(
            "{} is no longer exempt: the factory's hold keeps it back like any other",
            named(&self.0)
        )
    }
}
