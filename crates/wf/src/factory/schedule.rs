use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;

use super::Factory;
use crate::backup::Backup;
use crate::cli::ScheduleCommand;
use crate::commands::open_store;
use crate::hand::Hand;
use crate::output::Output;
use crate::schedule::{RunLine, Runs};

fn back_up_on_schedule(
    factory: &str,
    state_dir: &Path,
    into: &Path,
    keep: u32,
) -> Result<(), String> {
    let backed_up = || {
        let root = crate::logging::main_checkout()?;
        Backup {
            factory,
            os: &*jobs::job_runner()?,
            state_dir,
            root: &root,
            into: &root.join(into),
        }
        .make_and_keep(keep, crate::now())
    };
    backed_up()
        .map(|_| ())
        .map_err(|error: anyhow::Error| format!("{error:#}"))
}

impl Factory {
    pub(super) fn schedule(
        &self,
        command: &ScheduleCommand,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        std::fs::create_dir_all(state_dir)?;
        let mut store = open_store(state_dir, clock())?;
        match command {
            ScheduleCommand::List => {
                out.show(&crate::schedule::list(&mut store, &self.scheduled)?)?;
                Ok(ExitCode::SUCCESS)
            }
            ScheduleCommand::Run { name, taken, lane } => {
                let every = crate::schedule::find(&self.scheduled, name)?;
                let by_hand = crate::schedule::take_by_hand(&mut store, every, *taken, clock())?;
                let (sent, finished) = std::sync::mpsc::channel();
                let (
                    function,
                    state,
                    root,
                    gh,
                    scopes,
                    owner_checks,
                    checks_by_eye,
                    deciding_files,
                    default_branch,
                    memory_reserve,
                    slot_limits,
                    runs_checks_with,
                    offers,
                    owner_jobs,
                    stack_gates,
                    issue_queues,
                    guards,
                    default_worker,
                ) = (
                    every.run.clone(),
                    state_dir.to_path_buf(),
                    crate::logging::git_toplevel(),
                    self.gh.clone(),
                    self.scoped.clone(),
                    self.owner_checks.clone(),
                    self.checks_by_eye.clone(),
                    self.deciding_files.clone(),
                    self.default_branch(),
                    *self.memory_reserve,
                    self.slot_limits.clone(),
                    Some(self.runner_parts(state_dir)),
                    self.tools_offered(),
                    self.owner_jobs.clone(),
                    self.stack_gates(),
                    self.issue_queues(),
                    self.guards.in_force().to_vec(),
                    self.default_worker(),
                );
                let starts = self.starts_by();
                let factory = self.name.clone();
                let run = by_hand.taken.clone();
                let span = tracing::info_span!("schedule", function = run.name, run = run.run);
                std::thread::spawn(move || {
                    let _entered = span.enter();
                    let outcome = open_store(&state, crate::now()).map(|mut store| {
                        let mut hand = Hand {
                            store: &mut store,
                            state_dir: &state,
                            clock: &crate::now,
                            root,
                            gh,
                            scopes,
                            owner_checks,
                            checks_by_eye,
                            deciding_files,
                            default_branch,
                            starts,
                            memory_reserve,
                            slot_limits,
                            runs_checks_with,
                            offers,
                            answer_by: None,
                            guards,
                            owner_jobs,
                            default_worker: Some(default_worker),
                            stack_gates,
                            issue_queues,
                            out,
                        };
                        match &function {
                            Runs::Own(function) => function(&mut hand).err(),
                            Runs::Probes(probes) => {
                                crate::schedule::run_probes(&mut hand, probes).err()
                            }
                            Runs::Backup { into, keep } => {
                                back_up_on_schedule(&factory, &state, into, *keep).err()
                            }
                        }
                    });
                    let _ = sent.send(outcome);
                });
                let error = loop {
                    match finished.recv_timeout(crate::schedule::WATCH_EVERY) {
                        Ok(outcome) => break outcome?,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            break Some(String::from("it panicked"));
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    if let Some(why) =
                        crate::schedule::why_abandoned(every, *lane, by_hand.stop_at, clock())
                    {
                        tracing::warn!(
                            name: "schedule.abandoned",
                            function = by_hand.taken.name,
                            run = by_hand.taken.run,
                            why,
                            "schedule.abandoned"
                        );
                        tracker::Schedule::new(&mut store).end(
                            &by_hand.taken,
                            Some(&why),
                            clock(),
                        )?;
                        out.show(&RunLine::new(&by_hand.taken, Some(why)))?;
                        return Ok(ExitCode::from(crate::schedule::ABANDONED_EXIT));
                    }
                };
                tracker::Schedule::new(&mut store).end(
                    &by_hand.taken,
                    error.as_deref(),
                    clock(),
                )?;
                let line = RunLine::new(&by_hand.taken, error);
                out.show(&line)?;
                Ok(line.exit_code())
            }
        }
    }
}
