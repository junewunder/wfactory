use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use lane::{Clock, LanderSettled, Mode, Settings, Setup};
use serde::Serialize;

use super::chosen::ChosenBy;
use super::{Factory, SystemClock};
use crate::cli::LanderArgs;
use crate::commands::open_store;
use crate::output::{Output, Render};
use crate::said_once::said_once;
use crate::steps::LANDER_IDLES_EVENT;

pub(super) const STACKS_OF: u32 = 4;

impl Factory {
    pub(super) fn stack_size(&self) -> u32 {
        let own_lander = self.lander.by() == ChosenBy::Factory;
        if own_lander && self.lands_in_stacks_of.by() == ChosenBy::Wf {
            1
        } else {
            *self.lands_in_stacks_of
        }
    }

    pub(super) fn refused_stacks(&self) -> Result<(), String> {
        if self.stack_size() > 1 && self.lander.by() == ChosenBy::Factory {
            return Err(format!(
                "{}: .lands_in_stacks_of({}) lands changes together without calling the factory's own .lander(..), so what that one checks or does would be skipped for them: remove one of the two",
                self.name, *self.lands_in_stacks_of
            ));
        }
        Ok(())
    }

    pub(super) fn land(
        &self,
        os: &dyn os::Os,
        args: &LanderArgs,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let of = lane::LanderOf::chosen(self.scoped.as_ref(), args.scope.as_deref())?;
        if let Some(refused) =
            crate::up::no_manager_for_the_jobs_of(os, crate::up::Starting::Lander)
        {
            anyhow::bail!(refused);
        }
        let _lander = lane::hold_lander(state_dir, &self.branch, of.scope())?;
        let _awake = crate::awake::stay_awake(&match of.scope() {
            None => format!("the lander of {} is landing", self.branch),
            Some(scope) => format!("the lander of scope {scope} on {} is landing", self.branch),
        });
        let root = crate::logging::main_checkout().context(
            "a lander works the main git checkout of the directory it runs in, even from one of its worktrees",
        )?;
        self.refuse_no_base_to_land_on(crate::up::Starting::Lander, &root)?;
        let clock = SystemClock;
        let mut store = open_store(state_dir, clock.now())?;
        let mut setup = Setup {
            store: &mut store,
            os,
            clock: &clock,
            worker: &**self.worker,
            named_workers: self.named_workers.clone(),
            repo: self.repo(root),
            state_dir: state_dir.to_path_buf(),
            settings: Settings {
                build: os::Build::running()?.into(),
                lands_in_stacks_of: if args.once { 1 } else { self.stack_size() },
                ..self.settings(&of.holder(), Vec::new())
            },
            passed_env: self.passed_env(),
            prepare: self.prepare,
            watched: lane::Watched::default(),
            between_polls: None,
            kind: None,
            taken_by: None,
            scopes: self.scoped.clone(),
        };
        lane::end_waits_left_open(&mut setup)?;
        let mut said_it_idles = false;
        let mut serve = || -> anyhow::Result<ExitCode> {
            loop {
                let settled = lane::land_queue(&mut setup, *self.lander, &of, Mode::Once)?;
                for one in &settled {
                    out.show(&LandingLine::from(one))?;
                }
                said_it_idles &= settled.is_empty();
                if args.once {
                    return Ok(ExitCode::SUCCESS);
                }
                if settled.is_empty() {
                    if args.until_empty && of.is_quiet(setup.store, clock.now())? {
                        return Ok(ExitCode::SUCCESS);
                    }
                    if setup.watched.found_nothing() && !said_it_idles {
                        said_it_idles = true;
                        tracing::debug!(name: LANDER_IDLES_EVENT, holder = setup.settings.holder, "lander.idles");
                    }
                    clock.sleep(args.idle.unwrap_or(*self.idle));
                }
            }
        };
        let stopped = serve();
        let ended = lane::end_waits_left_open(&mut setup);
        let code = stopped?;
        ended?;
        Ok(code)
    }
}

#[derive(Debug, Serialize)]
pub(super) struct LandingLine {
    unit: i64,
    attempt: u32,
    candidate: i64,
    outcome: &'static str,
    note: String,
}

impl From<&LanderSettled> for LandingLine {
    fn from(settled: &LanderSettled) -> LandingLine {
        let note = match &settled.wrote {
            Err(error) => format!("not recorded: {error}"),
            Ok(Some(unit)) => format!("{}: unit now {}", settled.note(), unit.state),
            Ok(None) => settled.note(),
        };
        LandingLine {
            unit: settled.unit.0,
            attempt: settled.attempt,
            candidate: settled.candidate.0,
            outcome: settled.outcome_name(),
            note,
        }
    }
}

impl Render for LandingLine {
    fn human(&self) -> String {
        format!(
            "unit {} at attempt {}, candidate {}: {}",
            self.unit,
            self.attempt,
            self.candidate,
            said_once(self.outcome, &self.note)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Factory;

    #[test]
    fn stacks_beside_a_lander_of_the_factorys_own_are_refused() {
        let own = || Factory::new("f").lander(lane::serial);
        let why = own().lands_in_stacks_of(8).refused_stacks().unwrap_err();
        assert!(why.contains("remove one of the two"), "{why}");
        for fits in [
            own(),
            own().lands_in_stacks_of(1),
            Factory::new("f").lands_in_stacks_of(8),
        ] {
            assert_eq!(fits.refused_stacks(), Ok(()));
        }
    }

    #[test]
    fn wf_stacks_only_keyed_checks_until_the_factory_gives_a_number() {
        let stacks = |factory: Factory| {
            let settings = factory.settings("lander", Vec::new());
            (settings.lands_in_stacks_of, settings.stacks_unkeyed_checks)
        };
        assert_eq!(stacks(Factory::new("f")), (super::STACKS_OF, false));
        assert_eq!(stacks(Factory::new("f").lands_in_stacks_of(8)), (8, true));
        assert_eq!(stacks(Factory::new("f").lands_in_stacks_of(1)).0, 1);
        assert_eq!(stacks(Factory::new("f").lander(lane::serial)).0, 1);
    }
}
