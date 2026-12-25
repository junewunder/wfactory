use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;
use tracker::{LastRun, NewSetting, Runs, Up};

use super::Factory;
use crate::cli::UpArgs;
use crate::up::{KeptSettings, SettingChange, TakenOver};

impl Factory {
    pub(super) fn last_run(&self, state_dir: &Path) -> anyhow::Result<LastRun> {
        let live = state_dir.join(crate::commands::DATABASE_FILE);
        if !live.exists() {
            return Err(tracker::Error::NoRunToStartLike.into());
        }
        let (_dir, mut store) = super::in_flight::copy_of_the_state(state_dir, &live)?;
        Ok(Runs::new(&mut store).last_run()?)
    }

    pub(super) fn last_runs_variables(
        &self,
        state_dir: &Path,
        named: &[String],
        ignored_before: Option<&[SettingChange]>,
    ) -> anyhow::Result<Option<KeptSettings>> {
        Ok(self.last_run(state_dir)?.variables.and_then(|variables| {
            let from_this_shell = [named, &variables.only_named].concat();
            self.to_start_again_with(&variables.kept, &from_this_shell, ignored_before)
        }))
    }

    pub(super) fn what_it_takes_over(
        &self,
        last: &LastRun,
        up: &Up,
        args: &UpArgs,
        env: &BTreeMap<String, String>,
    ) -> anyhow::Result<TakenOver> {
        let run = &last.starts_from;
        refuse_other_variables(last, &args.change_setting, env)?;
        if up.kinds.is_none() {
            for kind in &run.kinds {
                self.kind_named(Some(kind)).with_context(|| {
                    format!(
                        "up started nothing: run {} had a lane of kind {kind}, so say with --kind which kinds to run",
                        run.id
                    )
                })?;
            }
        }
        if up.stack_lander.is_none() && run.stack_lander && self.stack_lander.is_none() {
            anyhow::bail!(
                "up started nothing: run {} kept the stack lander, and {}. To start without it, add --stack-lander=false",
                run.id,
                crate::stack_lander::NOT_SET_UP
            );
        }
        let settings = last
            .settings_beside(&up.session_settings)
            .cloned()
            .collect();
        Ok(TakenOver::of(
            last,
            up,
            &args.change_setting,
            &self.settings_shown(settings),
        ))
    }

    pub(super) fn env_like_the_last_run(
        &self,
        last: &LastRun,
        named: &[String],
    ) -> BTreeMap<String, String> {
        match &last.variables {
            None => self.passed_env(),
            Some(variables) => {
                let from_this_shell = [named, &variables.only_named].concat();
                self.env_with_the_runs_settings(&variables.kept, &from_this_shell)
            }
        }
    }

    pub(super) fn passed_on_only_by_the_last_run(
        &self,
        last: &LastRun,
        named: &[String],
    ) -> Vec<String> {
        let env = self.passed_env();
        let kept = last.variables.iter().flat_map(|with| with.kept.keys());
        kept.filter(|name| !named.contains(name) && !env.contains_key(*name))
            .filter(|name| !crate::job::PASSED_THROUGH.contains(&name.as_str()))
            .cloned()
            .collect()
    }
}

pub(super) fn settings_to_open_with(up: &Up, last: Option<&LastRun>) -> Vec<NewSetting> {
    let new = &up.session_settings;
    let taken_over = last
        .into_iter()
        .flat_map(|last| last.settings_beside(new))
        .map(|kept| NewSetting {
            worker: kept.worker.clone(),
            value: kept.value.clone(),
        });
    new.iter().cloned().chain(taken_over).collect()
}

fn refuse_other_variables(
    last: &LastRun,
    named: &[String],
    env: &BTreeMap<String, String>,
) -> anyhow::Result<()> {
    let Some(variables) = &last.variables else {
        return Ok(());
    };
    let run = last.starts_from.id;
    let missing: Vec<&str> = variables
        .only_named
        .iter()
        .filter(|name| !named.contains(name) && !env.contains_key(*name))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        anyhow::bail!(crate::up::values_asked_for(run, &missing));
    }
    let changes = crate::up::setting_changes(&variables.kept, env);
    let otherwise = crate::up::unnamed_changes(&changes, named);
    if !otherwise.is_empty() {
        anyhow::bail!(crate::up::passed_on_otherwise(run, &otherwise));
    }
    Ok(())
}
