use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::thread::JoinHandle;

use jiff::{SignedDuration, Timestamp};
use jobs::Jobs;
use lane::{
    CONFLICT_TAG, Kept, LEFT_BY_AN_EARLIER_LANDER, NameGuard, STACK_GATE_TAG, STACK_LANDER_DIR,
    StackLander,
};
use os::Os;
use store::Store;
use tracker::Runs;

use super::settler::Beside;
use super::{GateJobs, land, stop_every_job_of};
use crate::cli::StackLanderArgs;
use crate::commands::open_store;
use crate::output::Output;

pub fn land_and_give_back(
    held: &NameGuard,
    lander: &mut StackLander,
    beside: Option<Beside>,
    gate: &mut GateJobs<'_>,
    args: &StackLanderArgs,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let ended = land(lander, gate, args, out);
    drop(beside);
    if let Err(error) = gives_back_unless_kept(held, gate) {
        not_given_back(&error);
    }
    ended
}

fn gives_back_unless_kept(held: &NameGuard, gate: &mut GateJobs<'_>) -> anyhow::Result<()> {
    let Some(kept_by) = &gate.kept_by else {
        return Ok(());
    };
    if kept_by.still_keeps_one(gate.store)? {
        return Ok(());
    }
    gives_back(held, gate.store, gate.os, gate.poll, gate.clock)
}

fn gives_back(
    held: &NameGuard,
    store: &mut Store,
    os: &dyn Os,
    poll: SignedDuration,
    clock: &dyn Fn() -> Timestamp,
) -> anyhow::Result<()> {
    for tag in [STACK_GATE_TAG, CONFLICT_TAG] {
        let mut jobs = Jobs::new(store, os);
        stop_every_job_of(&mut jobs, tag, LEFT_BY_AN_EARLIER_LANDER, poll, clock)?;
    }
    lane::remove_stack_lander_builds(held, store.state_dir());
    Ok(())
}

fn not_given_back(error: &anyhow::Error) {
    tracing::warn!(name: "stack_lander.builds_not_given_back", why = %format!("{error:#}"), "stack_lander.builds_not_given_back");
}

pub fn give_back_what_was_left(
    state_dir: &Path,
    branch: &str,
    os: &dyn Os,
    poll: SignedDuration,
) -> anyhow::Result<()> {
    if !state_dir.join(STACK_LANDER_DIR).is_dir() {
        return Ok(());
    }
    let held = match lane::hold_stack_lander(state_dir, branch) {
        Ok(held) => held,
        Err(taken @ lane::Error::StackLanderTaken { .. }) => {
            tracing::info!(name: "stack_lander.builds_left_to_their_holder", why = %taken, "stack_lander.builds_left_to_their_holder");
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    let mut store = open_store(state_dir, crate::now())?;
    let run = Runs::new(&mut store).open_run()?;
    if run.is_some_and(|run| run.stack_lander) {
        return Ok(());
    }
    gives_back(&held, &mut store, os, poll, &crate::now)
}

type GiveBack = Arc<dyn Fn() -> anyhow::Result<()> + Send + Sync>;

pub struct LeftBuilds {
    give_back: GiveBack,
    looked: bool,
    removing: Option<JoinHandle<()>>,
}

impl LeftBuilds {
    pub fn new(give_back: impl Fn() -> anyhow::Result<()> + Send + Sync + 'static) -> LeftBuilds {
        LeftBuilds {
            give_back: Arc::new(give_back),
            looked: false,
            removing: None,
        }
    }

    pub fn look(&mut self, store: &mut Store, kept: &Kept) {
        match kept {
            Kept::Keeping(run) => match Runs::new(store).get(*run) {
                Ok(run) if run.stack_lander => self.looked = false,
                Ok(_) if self.looked => {}
                Ok(_) => {
                    self.looked = true;
                    self.starts();
                }
                Err(error) => not_given_back(&error.into()),
            },
            Kept::Closed(_) => {
                self.starts();
                self.waits();
            }
            Kept::NoRun | Kept::AnotherBuildInstalled { .. } => {}
        }
    }

    fn starts(&mut self) {
        if self.removing.as_ref().is_some_and(|it| !it.is_finished()) {
            return;
        }
        let give_back = self.give_back.clone();
        self.removing = Some(std::thread::spawn(move || {
            if let Err(error) = give_back() {
                not_given_back(&error);
            }
        }));
    }

    pub fn waits(&mut self) {
        if let Some(removing) = self.removing.take() {
            let _ = removing.join();
        }
    }
}
