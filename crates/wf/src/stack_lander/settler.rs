use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::thread::JoinHandle;

use jiff::SignedDuration;
use jobs::Policy;
use lane::{
    CONFLICT_TAG, ConflictSettler, Conflicts, LEFT_BY_AN_EARLIER_LANDER, RunCheck, StackLander,
    Turn,
};
use os::Os;
use signal_hook::consts::SIGTERM;

use super::GateJobs;
use crate::commands::open_store;

pub struct SettlesConflicts {
    pub os: Arc<dyn Os + Send + Sync>,
    pub with: RunCheck,
    pub checks_reused_with: Option<RunCheck>,
    pub gh: lane::Gh,
    pub repo: lane::Repo,
    pub state_dir: PathBuf,
    pub gate_status: String,
    pub keeps_at_most: u64,
    pub resolvers: Vec<lane::Resolver>,
    pub policy: Policy,
    pub env: BTreeMap<String, String>,
    pub poll: SignedDuration,
}

pub struct Beside {
    conflicts: Conflicts,
    stop: Sender<i32>,
    settles: Option<JoinHandle<()>>,
}

impl Beside {
    pub fn conflicts(&self) -> Conflicts {
        self.conflicts.clone()
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        let _ = self.stop.send(SIGTERM);
        if let Some(settles) = self.settles.take() {
            let _ = settles.join();
        }
    }
}

impl SettlesConflicts {
    pub fn starts(self, looks_again_after: SignedDuration) -> Beside {
        let conflicts = Conflicts::new();
        let (stop, ended_by) = std::sync::mpsc::channel();
        let span = tracing::info_span!("stack_lander.conflicts", branch = self.repo.branch);
        let board = conflicts.clone();
        let settles = std::thread::spawn(move || {
            let _entered = span.enter();
            if let Err(error) = self.until_told(board, &ended_by, looks_again_after) {
                tracing::warn!(name: "stack_lander.settles_no_conflicts", why = %format!("{error:#}"), "stack_lander.settles_no_conflicts");
            }
        });
        Beside {
            conflicts,
            stop,
            settles: Some(settles),
        }
    }

    fn until_told(
        self,
        conflicts: Conflicts,
        ended_by: &Receiver<i32>,
        looks_again_after: SignedDuration,
    ) -> anyhow::Result<()> {
        let state_dir = std::path::absolute(&self.state_dir)?;
        let mut env = self.env;
        env.insert(
            String::from(lane::WF_STATE_DIR),
            state_dir.to_string_lossy().into_owned(),
        );
        let mut store = open_store(&self.state_dir, crate::now())?;
        let mut jobs = GateJobs {
            store: &mut store,
            os: &*self.os,
            policy: self.policy,
            check: &self.with,
            quick_check: None,
            named_tests: None,
            reused_check: self.checks_reused_with.as_ref(),
            same_check: &[],
            env,
            output_dir: self.state_dir.join(lane::JOBS_DIR),
            poll: self.poll,
            room_poll: lane::DEFAULT_ROOM_POLL,
            clock: &crate::now,
            ended_by,
            ended: None,
            round_failed: false,
            kept_by: None,
        };
        jobs.stop_every_job_of(CONFLICT_TAG, LEFT_BY_AN_EARLIER_LANDER)?;
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let as_it_lands = StackLander::new(self.gh, self.repo, &self.state_dir, &self.gate_status)
            .most_ignored_bytes(self.keeps_at_most)
            .resolve_with(self.resolvers)
            .home(home);
        let mut settler = ConflictSettler::new(as_it_lands, conflicts);
        if self.checks_reused_with.is_some() {
            settler = settler.reuses_solutions();
        }
        loop {
            let wait = match jobs.settles_the_next(&mut settler) {
                Ok(Turn::Settled { .. } | Turn::LeftToItsLane { .. }) => SignedDuration::ZERO,
                Ok(Turn::NothingToSettle | Turn::CouldNotRun { .. } | Turn::Interrupted { .. }) => {
                    looks_again_after
                }
                Err(error) => {
                    tracing::warn!(name: "stack_lander.look_at_conflicts_failed", why = %format!("{error:#}"), "stack_lander.look_at_conflicts_failed");
                    looks_again_after
                }
            };
            if jobs.told_to_stop_within(wait)? {
                return Ok(());
            }
        }
    }
}
