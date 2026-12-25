use std::path::Path;

use experiments::{FrictionCount, Record};
use mining::FrictionName;
use wf::anyhow::{Context, Result};

pub fn targeted_by(experiment: &Record) -> Result<Option<FrictionName>> {
    experiment
        .friction
        .as_deref()
        .map(str::parse)
        .transpose()
        .with_context(|| {
            format!(
                "no trial of {} could count the friction it targets. {}",
                experiment.title(),
                experiment.ways_to_change_design()
            )
        })
}

pub fn count(trials_own_state_dir: &Path, friction: &FrictionName) -> FrictionCount {
    let counted = crate::friction_log::open(trials_own_state_dir)
        .and_then(|log| log.count_in_worker_sessions(friction));
    let count = match counted {
        Ok(counted) => FrictionCount {
            matching: counted.matching.map(|it| it as u64),
            calls: counted.calls.map(|it| it as u64),
        },
        Err(error) => {
            tracing::warn!(
                name: "trial.friction_uncounted",
                friction = friction.as_str(),
                why = %format!("{error:#}"),
                "trial.friction_uncounted"
            );
            return FrictionCount::UNKNOWN;
        }
    };
    tracing::info!(
        name: "trial.friction_counted",
        friction = friction.as_str(),
        matching = count.matching,
        calls = count.calls,
        "trial.friction_counted"
    );
    count
}
