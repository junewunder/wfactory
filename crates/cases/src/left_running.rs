use std::collections::BTreeSet;
use std::path::Path;

use os::{JOB_PREFIX, JobName, Os};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotStopped {
    pub services: Vec<JobName>,
    pub why: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItsLane {
    Lives,
    IsGone,
}

struct Logged {
    launched: BTreeSet<JobName>,
    ended: BTreeSet<JobName>,
}

impl Logged {
    fn read(state_dir: &Path) -> Result<Logged, logdb::Error> {
        let reader = logdb::Reader::open(&wf::log_path(state_dir), None)?;
        let named_in = |event: &str| -> Result<BTreeSet<JobName>, logdb::Error> {
            let rows = reader.events(&logdb::Filter {
                name: Some(event.to_owned()),
                limit: u32::MAX,
                ..Default::default()
            })?;
            Ok(rows
                .iter()
                .filter_map(|row| JobName::new(row.fields["name"].as_str()?).ok())
                .collect())
        };
        Ok(Logged {
            launched: named_in(jobs::LAUNCHED_EVENT)?,
            ended: named_in(jobs::ENDED_EVENT)?,
        })
    }
}

pub(crate) fn stop_left_running(
    state_dir: &Path,
    os: &dyn Os,
    its_lane: ItsLane,
) -> Vec<NotStopped> {
    let mut not_stopped = Vec::new();
    let mut tried = BTreeSet::new();
    loop {
        let logged = match Logged::read(state_dir) {
            Ok(logged) => logged,
            Err(error) => {
                not_stopped.push(NotStopped {
                    services: Vec::new(),
                    why: format!("its log does not tell which services it started: {error}"),
                });
                return not_stopped;
            }
        };
        let loaded = match os.names(JOB_PREFIX) {
            Ok(loaded) => loaded,
            Err(unreachable) => {
                let services: Vec<JobName> = logged
                    .launched
                    .into_iter()
                    .filter(|name| !logged.ended.contains(name) && !tried.contains(name))
                    .collect();
                if !services.is_empty() || its_lane == ItsLane::Lives {
                    not_stopped.push(NotStopped {
                        services,
                        why: unreachable.why,
                    });
                }
                return not_stopped;
            }
        };
        let left: Vec<JobName> = loaded
            .into_iter()
            .filter(|name| logged.launched.contains(name) && !tried.contains(name))
            .collect();
        if left.is_empty() {
            return not_stopped;
        }
        for name in left {
            match os.forget(&name, None) {
                Ok(()) => tracing::info!(
                    name: "trial.service_stopped",
                    service = name.as_str(),
                    "trial.service_stopped"
                ),
                Err(error) => not_stopped.push(NotStopped {
                    services: vec![name.clone()],
                    why: error.to_string(),
                }),
            }
            tried.insert(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use os::{Call, Observed, Scripted};
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;

    const ENDED_LONG_AGO: &str = "wf-aaaaaaaa-1";
    const RUNS: &str = "wf-aaaaaaaa-2";
    const FAILED: &str = "wf-aaaaaaaa-3";
    const OF_ANOTHER_TRIAL: &str = "wf-bbbbbbbb-2";
    const NOT_ANSWERING: &str = "Failed to connect to bus";

    fn job(name: &str) -> JobName {
        JobName::new(name).unwrap()
    }

    fn a_trial_that_launched_three_jobs() -> tempfile::TempDir {
        a_trial_that_launched(&[ENDED_LONG_AGO, RUNS, FAILED])
    }

    fn a_trial_that_launched(jobs: &[&str]) -> tempfile::TempDir {
        let state = tempfile::tempdir().unwrap();
        let (layer, guard) = logdb::open(&wf::log_path(state.path()), String::from("t"), |error| {
            panic!("{error}")
        })
        .unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            for launched in jobs {
                tracing::info!(name = *launched, "job.launched");
            }
            tracing::info!(name = ENDED_LONG_AGO, "job.ended");
        });
        drop(guard);
        state
    }

    fn a_machine_that_runs(services: &[&str]) -> Scripted {
        let os = Scripted::new();
        for service in services {
            os.set(&job(service), Observed::Starting);
        }
        os
    }

    #[test]
    fn only_the_loaded_services_its_log_names_are_stopped_and_cleared() {
        let state = a_trial_that_launched_three_jobs();
        let os = a_machine_that_runs(&[RUNS, FAILED, OF_ANOTHER_TRIAL]);
        assert_eq!(stop_left_running(state.path(), &os, ItsLane::IsGone), []);
        assert_eq!(os.forgets(), [job(RUNS), job(FAILED)]);
        assert_eq!(os.names(JOB_PREFIX).unwrap(), [job(OF_ANOTHER_TRIAL)]);
    }

    #[test]
    fn a_manager_that_does_not_answer_is_asked_once_and_the_services_not_known_to_have_ended_are_named()
     {
        let state = a_trial_that_launched_three_jobs();
        let os = a_machine_that_runs(&[RUNS, FAILED]);
        os.unreachable(NOT_ANSWERING);
        assert_eq!(
            stop_left_running(state.path(), &os, ItsLane::IsGone),
            [NotStopped {
                services: vec![job(RUNS), job(FAILED)],
                why: String::from(NOT_ANSWERING),
            }]
        );
        assert_eq!(os.calls(), [Call::Names(JOB_PREFIX.to_owned())]);
    }

    #[test]
    fn once_all_its_jobs_ended_only_a_lane_that_lives_may_have_started_more() {
        let state = a_trial_that_launched(&[ENDED_LONG_AGO]);
        let os = a_machine_that_runs(&[]);
        os.unreachable(NOT_ANSWERING);
        assert_eq!(stop_left_running(state.path(), &os, ItsLane::IsGone), []);
        assert_eq!(
            stop_left_running(state.path(), &os, ItsLane::Lives),
            [NotStopped {
                services: Vec::new(),
                why: String::from(NOT_ANSWERING),
            }]
        );
    }

    #[test]
    fn a_trial_without_a_log_says_its_services_are_not_known() {
        let state = tempfile::tempdir().unwrap();
        let os = a_machine_that_runs(&[RUNS]);
        let not_stopped = stop_left_running(state.path(), &os, ItsLane::IsGone);
        let [NotStopped { services, why }] = &not_stopped[..] else {
            panic!("{not_stopped:?}");
        };
        assert!(services.is_empty(), "{services:?}");
        assert!(why.contains("which services it started"), "{why}");
        assert_eq!(os.forgets(), []);
    }
}
