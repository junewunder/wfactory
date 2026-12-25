use std::path::PathBuf;

use jobs::JobId;
use lane::{COULD_NOT_RUN, FinishedCheck, HowItRan, JobNow, Judged};
use serde_json::Value;

use super::conversation::codex_thread_of;
use super::{Served, Server};
use crate::hand::Hand;
use crate::hook::Step;
use crate::hook::hearing::Surroundings;
use crate::panics::caught;

pub type ExplainsFailures = fn(&FailedHere, &Hand<'_, ()>) -> anyhow::Result<Option<String>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedRun {
    pub name: String,
    pub job: JobId,
    pub output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedHere {
    pub runs: Vec<FailedRun>,
    pub checkout: PathBuf,
    pub session: String,
    pub step: Option<Step>,
}

#[derive(Clone, Default)]
pub struct Explainers {
    pub each: Vec<ExplainsFailures>,
    pub surroundings: Option<Surroundings>,
}

impl FailedRun {
    pub(crate) fn of_check(finished: &FinishedCheck) -> Option<FailedRun> {
        matches!(finished.judged, Judged::Fail { .. }).then(|| FailedRun {
            name: finished.check.clone(),
            job: finished.job,
            output: finished.output.clone(),
        })
    }

    pub(crate) fn of_job(now: &JobNow) -> Option<FailedRun> {
        let JobNow::Ended { ran, .. } = now else {
            return None;
        };
        let failed = match ran.how {
            HowItRan::Exited { code } => code != 0 && !COULD_NOT_RUN.contains(&code),
            HowItRan::TimedOut { .. } => true,
            HowItRan::Lost { .. } => false,
        };
        failed.then(|| FailedRun {
            name: ran.name.clone(),
            job: JobId(ran.job),
            output: ran.output.clone(),
        })
    }
}

impl Explainers {
    fn explain(&self, failed: &FailedHere) -> Option<String> {
        let surroundings = Surroundings {
            root: Some(failed.checkout.clone()),
            ..self.surroundings.clone()?
        };
        let said: Vec<String> = self
            .each
            .iter()
            .filter_map(|explains| {
                let explained = caught(|| explains(failed, &surroundings.hand()));
                let why = match explained {
                    Ok(Ok(said)) => return said,
                    Ok(Err(error)) => format!("{error:#}"),
                    Err(panicked) => format!("panicked at {}: {}", panicked.at, panicked.words),
                };
                tracing::warn!(name: "mcp.failure_not_explained", why, "mcp.failure_not_explained");
                None
            })
            .filter(|said| !said.trim().is_empty())
            .collect();
        (!said.is_empty()).then(|| said.join("\n\n"))
    }
}

impl Server<'_> {
    pub(super) fn explained(
        &self,
        params: &Value,
        (checkout, runs): &(PathBuf, Vec<FailedRun>),
    ) -> Option<String> {
        self.explainers.explain(&FailedHere {
            runs: runs.clone(),
            checkout: checkout.clone(),
            session: self.conversation(params),
            step: match &self.session {
                Served::Lane(scope) => Some(Step {
                    unit: scope.unit.id,
                    attempt: scope.attempt,
                    effect: scope.effect,
                }),
                Served::Owner(_) => None,
            },
        })
    }

    fn conversation(&self, params: &Value) -> String {
        if let Some(thread) = codex_thread_of(params) {
            return thread.to_owned();
        }
        match &self.session {
            Served::Lane(scope) => scope.session.clone(),
            Served::Owner(owner) => {
                let ids = &owner.ids;
                let first_server = owner.scope.took_over_from.first();
                [&ids.session, &ids.codex_thread, &ids.thread]
                    .into_iter()
                    .find_map(Clone::clone)
                    .unwrap_or_else(|| first_server.unwrap_or(&owner.scope.server).clone())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jiff::SignedDuration;
    use lane::{HowItRan, JobNow, Ran};

    use super::FailedRun;

    #[test]
    fn a_job_failed_when_it_exited_with_a_verdict_against_it_or_ran_past_its_limit() {
        let limit = SignedDuration::from_secs(1);
        let lost = HowItRan::Lost {
            why: String::from("stopped"),
        };
        for (how, failed) in [
            (HowItRan::Exited { code: 0 }, false),
            (HowItRan::Exited { code: 1 }, true),
            (HowItRan::Exited { code: 75 }, false),
            (HowItRan::Exited { code: 127 }, false),
            (HowItRan::TimedOut { limit }, true),
            (lost, false),
        ] {
            let ended = JobNow::Ended {
                ran: Ran {
                    name: String::from("fold"),
                    how: how.clone(),
                    output: PathBuf::from("/out"),
                    ms: 1,
                    job: 1,
                },
                output_tail: String::new(),
            };
            assert_eq!(FailedRun::of_job(&ended).is_some(), failed, "{how:?}");
        }
    }
}
