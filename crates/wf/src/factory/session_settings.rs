use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use store::Store;
use tracker::{
    Acting, ClearedSettings, DEFAULT_WORKER, NewSetting, Runs, SetFor, Setting, SettingValue,
    Tracker,
};

use super::Factory;
use super::personal::ReadFrom;
use crate::cli::{SettingsCommand, SettingsOf};
use crate::commands::open_store;
use crate::output::Output;
use crate::unit_name::Repositories;
use crate::up::{SettingShown, SettingsListed, SettingsNow};

pub(super) fn settings_cleared(command: &SettingsCommand) -> ClearedSettings<'_> {
    match command {
        SettingsCommand::Clear {
            model,
            effort,
            worker,
            use_worker,
            pause_below,
            provider,
            ..
        } => ClearedSettings {
            worker: worker.as_deref(),
            provider: provider.as_deref(),
            model: *model,
            effort: *effort,
            pause_below: *pause_below,
            use_worker: *use_worker,
        },
        SettingsCommand::Set { .. } | SettingsCommand::List | SettingsCommand::Personal => {
            ClearedSettings::default()
        }
    }
}

impl Factory {
    pub(crate) fn session_settings(
        &self,
        command: &SettingsCommand,
        acting: &Acting,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let now = clock();
        let changed = match command {
            SettingsCommand::Personal => {
                out.show(&self.personal_settings(ReadFrom::Shell)?)?;
                return Ok(ExitCode::SUCCESS);
            }
            SettingsCommand::List => {
                let mut store = open_store(state_dir, now)?;
                out.show(&SettingsListed {
                    settings: self.settings_shown(Runs::new(&mut store).settings()?),
                })?;
                return Ok(ExitCode::SUCCESS);
            }
            SettingsCommand::Set { of, .. } => {
                let mut store = open_store(state_dir, now)?;
                let new = self.settings_asked(command)?;
                let set_for = self.set_for(of, &mut store)?;
                Runs::new(&mut store)
                    .acting(acting)
                    .set(set_for, &new, now)?
            }
            SettingsCommand::Clear { of, .. } => {
                let mut store = open_store(state_dir, now)?;
                let set_for = self.set_for(of, &mut store)?;
                Runs::new(&mut store)
                    .acting(acting)
                    .clear(set_for, settings_cleared(command))?
            }
        };
        out.show(&SettingsNow {
            place: changed.place,
            settings: self.settings_shown(changed.after),
        })?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn settings_asked(
        &self,
        command: &SettingsCommand,
    ) -> anyhow::Result<Vec<NewSetting>> {
        let SettingsCommand::Set {
            of,
            model,
            effort,
            worker,
            use_worker,
            pause_below,
            provider,
            ..
        } = command
        else {
            return Ok(Vec::new());
        };
        let mut new = self.new_settings(model.as_deref(), *effort, worker.as_deref())?;
        if let Some(worker) = use_worker {
            new.push(self.new_worker_to_use(worker)?);
        }
        if let Some(percent) = *pause_below {
            new.push(self.new_pause_level(percent, provider.as_deref())?);
        }
        if let Some(kind) = &of.kind {
            self.refuse_unknown_kind(kind)?;
        }
        Ok(new)
    }

    fn set_for<'a>(&self, of: &'a SettingsOf, store: &mut Store) -> anyhow::Result<SetFor<'a>> {
        Ok(match (&of.unit, &of.kind) {
            (Some(unit), _) => {
                let root = crate::logging::git_toplevel();
                let repositories = Repositories {
                    issue_queues: &self.issue_queues(),
                    root: root.as_deref(),
                };
                SetFor::Unit(unit.unit(&Tracker::new(store), repositories)?)
            }
            (None, Some(kind)) => SetFor::Kind(kind),
            (None, None) => SetFor::OpenRun,
        })
    }

    pub(super) fn refuse_unknown_kind(&self, kind: &str) -> anyhow::Result<()> {
        let kinds = self.program_kinds();
        anyhow::ensure!(
            kinds.iter().any(|known| known == kind),
            "{} works no units of kind {kind:?}: its kinds are {}",
            self.name,
            kinds.join(", ")
        );
        Ok(())
    }

    fn worker_names(&self) -> Vec<&str> {
        std::iter::once(DEFAULT_WORKER)
            .chain(self.named_workers.keys().map(String::as_str))
            .collect()
    }

    fn pinned_model_of(&self, worker: &str) -> Option<&str> {
        if worker == DEFAULT_WORKER {
            self.worker.pinned_model()
        } else {
            self.named_workers.get(worker)?.pinned_model()
        }
    }

    pub(super) fn settings_shown(&self, settings: Vec<Setting>) -> Vec<SettingShown> {
        settings
            .into_iter()
            .map(|setting| SettingShown {
                no_longer_applies: self.why_it_no_longer_applies(&setting),
                setting,
            })
            .collect()
    }

    fn why_it_no_longer_applies(&self, setting: &Setting) -> Option<String> {
        if let SettingValue::UseWorker(worker) = &setting.value {
            return match self.how_to_choose_a_worker() {
                Some(refused) => Some(refused),
                None => self
                    .refuse_unknown_worker(worker)
                    .err()
                    .map(|why| why.to_string()),
            };
        }
        let SettingValue::Model(_) = setting.value else {
            return None;
        };
        let worker = setting.worker.as_deref()?;
        let pinned = self.pinned_model_of(worker)?;
        Some(format!(
            "{} now pins the model of worker {worker} to {pinned} and changes it by a pull request",
            self.name
        ))
    }

    fn how_to_choose_a_worker(&self) -> Option<String> {
        self.keeps_the_choice_of_worker
            .as_ref()
            .map(|how| format!("{} keeps the choice of worker to itself: {how}", self.name))
    }

    fn refuse_unknown_worker(&self, worker: &str) -> anyhow::Result<()> {
        let workers = self.worker_names();
        anyhow::ensure!(
            workers.contains(&worker),
            "{} has no worker {worker:?}: its workers are {}",
            self.name,
            workers.join(", ")
        );
        Ok(())
    }

    fn new_worker_to_use(&self, worker: &str) -> anyhow::Result<NewSetting> {
        if let Some(refused) = self.how_to_choose_a_worker() {
            anyhow::bail!(refused);
        }
        self.refuse_unknown_worker(worker)?;
        Ok(NewSetting {
            worker: None,
            value: SettingValue::UseWorker(worker.to_owned()),
        })
    }

    fn refuse_pinned_model(&self, worker: &str) -> anyhow::Result<()> {
        if let Some(pinned) = self.pinned_model_of(worker) {
            anyhow::bail!(
                "{} pins the model of worker {worker} to {pinned}: this factory changes it by a pull request, not by a setting. Its effort can be set with --effort",
                self.name
            );
        }
        Ok(())
    }

    fn worker_to_name(&self, workers: &[&str]) -> anyhow::Error {
        let (pinned, free): (Vec<&str>, Vec<&str>) = workers
            .iter()
            .partition(|worker| self.pinned_model_of(worker).is_some());
        let models: BTreeSet<&str> = pinned
            .iter()
            .filter_map(|worker| self.pinned_model_of(worker))
            .collect();
        let models = models.into_iter().collect::<Vec<_>>().join(", ");
        if free.is_empty() {
            return anyhow::anyhow!(
                "{} pins the model of every worker, to {models}: this factory changes it by a pull request, not by a setting. Effort can be set with --effort",
                self.name
            );
        }
        let others = if pinned.is_empty() {
            String::new()
        } else {
            format!(
                ". The others are pinned to {models}, which this factory changes by a pull request"
            )
        };
        anyhow::anyhow!(
            "{} has {} workers, and a model is one worker's: add --worker with one of {}{others}",
            self.name,
            workers.len(),
            free.join(", ")
        )
    }

    fn new_pause_level(&self, percent: u32, provider: Option<&str>) -> anyhow::Result<NewSetting> {
        let providers: BTreeSet<&str> = self.plans().map(lane::Plan::name).collect();
        anyhow::ensure!(
            !providers.is_empty(),
            "no worker of {} reports its plan's usage, so a pause level would pause nothing",
            self.name
        );
        if let Some(provider) = provider {
            anyhow::ensure!(
                providers.contains(provider),
                "{} has no worker on provider {provider:?}: its providers are {}",
                self.name,
                providers.into_iter().collect::<Vec<_>>().join(", ")
            );
        }
        Ok(NewSetting {
            worker: None,
            value: SettingValue::PauseBelow {
                percent,
                provider: provider.map(str::to_owned),
            },
        })
    }

    pub(super) fn new_settings(
        &self,
        model: Option<&str>,
        effort: Option<tracker::Effort>,
        worker: Option<&str>,
    ) -> anyhow::Result<Vec<NewSetting>> {
        let workers = self.worker_names();
        if let Some(worker) = worker {
            self.refuse_unknown_worker(worker)?;
        }
        let model = model
            .map(|model| {
                let worker = match (worker, &workers[..]) {
                    (Some(worker), _) => worker,
                    (None, [worker]) => *worker,
                    (None, several) => return Err(self.worker_to_name(several)),
                };
                self.refuse_pinned_model(worker)?;
                Ok(NewSetting {
                    worker: Some(worker.to_owned()),
                    value: SettingValue::Model(model.to_owned()),
                })
            })
            .transpose()?;
        let effort = effort.map(|effort| NewSetting {
            worker: worker.map(str::to_owned),
            value: SettingValue::Effort(effort),
        });
        Ok(model.into_iter().chain(effort).collect())
    }
}
