use std::path::PathBuf;

use jobs::JobId;
use lane::{FinishedCheck, JobNow, Judged};
use serde_json::Value;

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
            name: match &finished.target {
                Some(target) => format!("{} {target}", finished.check),
                None => finished.check.clone(),
            },
            job: finished.job,
            output: finished.output.clone(),
        })
    }

    pub(crate) fn of_job(now: &JobNow) -> Option<FailedRun> {
        let JobNow::Ended {
            ran,
            judged: Judged::Fail { .. },
            ..
        } = now
        else {
            return None;
        };
        Some(FailedRun {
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
        if let Some((_, session, _)) = self.session_open_in_the_app(params) {
            return session.to_owned();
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
    use jiff::SignedDuration;
    use os::{Disk, End, How, Observed};
    use serde_json::json;

    use super::super::for_tests::{every_job_runs, owner_session, serving};

    const ROOMY: Disk = Disk {
        free: 500 << 30,
        total: 1000 << 30,
    };
    const FULL: Disk = Disk {
        free: 1 << 30,
        ..ROOMY
    };

    #[test]
    fn a_job_failed_when_a_check_that_ended_as_it_did_would_have() {
        let exits = |code| (How::Exited { code }, false);
        let times_out = (How::Signaled { signal: 15 }, true);
        for ((how, timed_out), disk, failed) in [
            (exits(0), ROOMY, false),
            (exits(1), ROOMY, true),
            (exits(75), ROOMY, false),
            (exits(127), ROOMY, false),
            (times_out, ROOMY, true),
            ((How::Signaled { signal: 9 }, false), ROOMY, false),
            (exits(0), FULL, false),
            (exits(1), FULL, false),
            (times_out, FULL, false),
        ] {
            let state = tempfile::tempdir().unwrap();
            let os = every_job_runs();
            os.set_disk(Ok(ROOMY));
            let mut server = serving(owner_session(false), state.path(), &os);
            let past_its_limit = server.clock.now() + SignedDuration::from_hours(1);
            let mut ask = |tool: &str, arguments| server.answer_of(tool, arguments, None);
            ask("start_job", json!({"name": "build"}));
            os.set(
                &os.starts()[0].name,
                Observed::Ended(End {
                    how,
                    ended_at: Some(past_its_limit),
                    memory_peak: None,
                    cpu_ns: None,
                    timed_out,
                    asleep: None,
                }),
            );
            os.set_disk(Ok(disk));
            let answer = ask("job", json!({"id": 1}));
            assert_eq!(
                answer.failed().is_some(),
                failed,
                "{how:?} timed out {timed_out} with {disk:?}: {answer:?}"
            );
        }
    }
}
