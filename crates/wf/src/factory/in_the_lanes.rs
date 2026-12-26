use std::path::Path;

use os::Os;

use super::Factory;
use super::describe::{plain_provider, what_it_takes};
use crate::cli::FactoryCommand;
use crate::describe::Unprinted;
use crate::up::Compared;

impl Factory {
    pub(super) fn compared(&self) -> Compared {
        let named = self.named_workers.iter().map(|(name, worker)| {
            (
                format!("worker {name}"),
                in_words(&**worker, &lane::WorkerChoice::default()),
            )
        });
        let units = self
            .programs
            .kinds()
            .map(|kind| (format!("kind of unit {kind}"), String::from("defined")));
        let lanes = self.lane_kinds().into_iter().map(|lane| {
            (
                format!("kind of lane {}", lane.name()),
                what_it_takes(&lane),
            )
        });
        let functions = self.scheduled.iter().map(|function| {
            (
                format!("scheduled function {}", function.name),
                format!("every {:#}", function.interval),
            )
        });
        [
            (
                String::from("default worker"),
                in_words(&**self.worker, &lane::WorkerChoice::default()),
            ),
            (
                String::from("remote and branch"),
                match &self.fork {
                    None => format!("{} {}", *self.remote, *self.branch),
                    Some(fork) => format!(
                        "{} {}, pushing to the fork {fork}",
                        *self.remote, *self.branch
                    ),
                },
            ),
        ]
        .into_iter()
        .chain(named)
        .chain(units)
        .chain(lanes)
        .chain(functions)
        .collect()
    }

    pub(super) fn default_worker_with(&self, settings: &[tracker::NewSetting]) -> String {
        let model = settings.iter().find_map(|new| match &new.value {
            tracker::SettingValue::Model(model)
                if new.worker.as_deref() == Some(tracker::DEFAULT_WORKER) =>
            {
                Some(model.clone())
            }
            _ => None,
        });
        let choice = lane::WorkerChoice {
            model,
            ..lane::WorkerChoice::default()
        };
        in_words(&**self.worker, &choice)
    }

    pub(super) fn refuse_another_factory_in_the_lanes(
        &self,
        os: &dyn Os,
        root: &Path,
        exe: &Path,
    ) -> anyhow::Result<()> {
        if os.manager_answers().is_err() {
            return Ok(());
        }
        let mut lanes_env = os.environment()?;
        lanes_env.extend(self.passed_env());
        let lanes = crate::up::described_in_the_lanes(exe, root, &lanes_env)?;
        let differs = self.compared().against_the_lanes(&lanes);
        if differs.is_empty() {
            return Ok(());
        }
        let unprinted = Unprinted::new(self.env_not_to_print());
        anyhow::bail!(crate::up::another_factory_refused(
            &differs, root, &unprinted
        ))
    }

    pub(super) fn refuse_to_plan_another_factory(
        &self,
        os: &dyn Os,
        root: &Path,
        command: &FactoryCommand,
    ) -> anyhow::Result<()> {
        match command {
            FactoryCommand::Up(up) if !up.back && !up.keep_settings && !up.like_last => {
                let exe = os::executable()?;
                let exe = exe.canonicalize().unwrap_or(exe);
                self.refuse_another_factory_in_the_lanes(os, root, &exe)
            }
            _ => Ok(()),
        }
    }
}

fn in_words(worker: &dyn lane::Worker, choice: &lane::WorkerChoice) -> String {
    let provider = plain_provider(worker.provider());
    match worker.asked_model(choice) {
        Some(model) => format!("{provider} with model {model}"),
        None => provider,
    }
}
