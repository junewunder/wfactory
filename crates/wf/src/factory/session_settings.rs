use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use store::Store;
use tracker::{
    Acting, ClearedSettings, DEFAULT_WORKER, NewSetting, Runs, SetFor, SettingValue, Tracker,
};

use super::Factory;
use crate::cli::{SettingsCommand, SettingsOf};
use crate::commands::open_store;
use crate::output::Output;
use crate::unit_name::Repositories;
use crate::up::{SettingsListed, SettingsNow};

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
        let mut store = open_store(state_dir, now)?;
        let changed = match command {
            SettingsCommand::List => {
                out.show(&SettingsListed {
                    settings: Runs::new(&mut store).settings()?,
                })?;
                return Ok(ExitCode::SUCCESS);
            }
            SettingsCommand::Set {
                of,
                model,
                effort,
                worker,
                ..
            } => {
                let new = self.new_settings(model.as_deref(), *effort, worker.as_deref())?;
                if let Some(kind) = &of.kind {
                    self.refuse_unknown_kind(kind)?;
                }
                let set_for = self.set_for(of, &mut store)?;
                Runs::new(&mut store)
                    .acting(acting)
                    .set(set_for, &new, now)?
            }
            SettingsCommand::Clear {
                of,
                model,
                effort,
                worker,
                ..
            } => {
                let set_for = self.set_for(of, &mut store)?;
                let cleared = ClearedSettings {
                    worker: worker.as_deref(),
                    model: *model,
                    effort: *effort,
                };
                Runs::new(&mut store)
                    .acting(acting)
                    .clear(set_for, cleared)?
            }
        };
        out.show(&SettingsNow {
            place: changed.place,
            settings: changed.after,
        })?;
        Ok(ExitCode::SUCCESS)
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

    fn refuse_unknown_kind(&self, kind: &str) -> anyhow::Result<()> {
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

    fn new_settings(
        &self,
        model: Option<&str>,
        effort: Option<tracker::Effort>,
        worker: Option<&str>,
    ) -> anyhow::Result<Vec<NewSetting>> {
        let workers = self.worker_names();
        if let Some(worker) = worker {
            anyhow::ensure!(
                workers.contains(&worker),
                "{} has no worker {worker:?}: its workers are {}",
                self.name,
                workers.join(", ")
            );
        }
        let model = model
            .map(|model| {
                let worker = match (worker, &workers[..]) {
                    (Some(worker), _) => worker,
                    (None, [worker]) => *worker,
                    (None, several) => anyhow::bail!(
                        "{} has {} workers, and a model is one worker's: add --worker with one of {}",
                        self.name,
                        several.len(),
                        several.join(", ")
                    ),
                };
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
