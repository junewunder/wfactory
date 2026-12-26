use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use lane::{
    CheckRunner, Clock, Judged, OwnerCheckRun, OwnerChecks, OwnerScope, RunAsk, SharedRun,
    Unanswered,
};
use serde::Serialize;

use super::{Factory, SystemClock};
use crate::cli::RunCheckArgs;
use crate::commands::open_store;
use crate::job::{ended_by_signal, ending_signals};
use crate::job_run::PATIENCE;
use crate::output::{Output, Render};

const FAILED_EXIT: u8 = 1;
pub const NO_VERDICT_EXIT: u8 = 2;

struct UntilASignal {
    signals: Receiver<i32>,
    heard: Cell<Option<i32>>,
}

impl UntilASignal {
    fn heard(&self) -> Option<i32> {
        if self.heard.get().is_none() {
            self.heard.set(self.signals.try_recv().ok());
        }
        self.heard.get()
    }
}

impl Clock for UntilASignal {
    fn now(&self) -> Timestamp {
        SystemClock.now()
    }

    fn awake(&self) -> SignedDuration {
        SystemClock.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        if self.heard().is_some() {
            return;
        }
        match self.signals.recv_timeout(duration.unsigned_abs()) {
            Ok(signal) => self.heard.set(Some(signal)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => SystemClock.sleep(duration),
        }
    }

    fn is_called_off(&self) -> bool {
        self.heard().is_some()
    }
}

impl Factory {
    pub(super) fn run_check(
        &self,
        args: &RunCheckArgs,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        self.refuse_an_unknown_check(&args.check)?;
        let checkout = crate::logging::git_toplevel()
            .context("no git checkout here: run it inside the one to check")?;
        let clock = UntilASignal {
            signals: ending_signals()?,
            heard: Cell::new(None),
        };
        let mut store = open_store(state_dir, clock.now())?;
        let os = jobs::job_runner()?;
        let settings = self.settings("run-check", Vec::new());
        let passed_env = self.passed_env();
        let mut runner = CheckRunner {
            store: &mut store,
            os: &*os,
            clock: &clock,
            state_dir,
            passed_env: &passed_env,
            memory_reserve: settings.memory_reserve,
            machine_file: settings.machine_file.as_deref(),
            stop_timeout: settings.stop_timeout,
            poll: settings.poll,
            room_poll: settings.room_poll,
            prepare: self.prepare,
            max_attempts: settings.max_attempts,
        };
        let scope = OwnerScope::new(checkout.clone(), Vec::new(), None)
            .with_checks(self.owner_checks.clone());
        let run = run_to_its_end(&scope, &mut runner, args, out)?;
        let signal = clock.heard().filter(|_| {
            matches!(
                run,
                OwnerCheckRun::Running { .. } | OwnerCheckRun::WaitingForRoom { .. }
            )
        });
        if let Some(signal) = signal {
            let stopped = scope.stop_started(&mut runner)?;
            out.show(&CalledOff {
                check: args.check.clone(),
                signal,
                left: run.job().filter(|job| !stopped.contains(job)),
                stopped,
            })?;
            return Ok(ended_by_signal(signal));
        }
        let mut answered = Answered::of(&args.check, &run);
        if let OwnerCheckRun::Ended(finished) = &run
            && let Some(before) = scope.failed_before(runner.store, &self.repo(checkout), finished)
        {
            answered.in_words = format!(
                "{}\n\n{}",
                answered.in_words.trim_end(),
                before.in_words(None)
            );
        }
        out.show(&answered)?;
        Ok(ExitCode::from(answered.exit_code))
    }

    fn refuse_an_unknown_check(&self, name: &str) -> anyhow::Result<()> {
        let names: Vec<String> = self
            .owner_checks
            .iter()
            .map(lane::OwnerCheck::name_to_ask_for)
            .collect();
        anyhow::ensure!(
            !names.is_empty(),
            "this factory names no check to run here: add one to its program with Factory::owner_check"
        );
        anyhow::ensure!(
            self.owner_checks
                .iter()
                .any(|check| check.is_asked_for_by(name)),
            "{name:?} is not a check of this factory: name one of {}",
            names.join(", ")
        );
        Ok(())
    }
}

fn run_to_its_end(
    scope: &OwnerScope,
    runner: &mut CheckRunner<'_>,
    args: &RunCheckArgs,
    out: Output,
) -> anyhow::Result<OwnerCheckRun> {
    let mut checks = OwnerChecks::new();
    let mut unanswered = Unanswered::new();
    let shown = Cell::new(Ok(()));
    let mut ask = RunAsk {
        check: args.check.clone(),
        wait: PATIENCE,
        restart: args.restart,
    };
    loop {
        let run =
            scope.run_check_telling(runner, &ask, &mut checks, &mut unanswered, &|started| {
                shown.set(out.show(&Began {
                    check: args.check.clone(),
                    job: started.job.id,
                    output: started.job.spec.output.clone(),
                    started_by: started.shared.map(SharedRun::whose),
                }));
            })?;
        shown.replace(Ok(()))?;
        if !matches!(run, OwnerCheckRun::Running { .. }) || runner.clock.is_called_off() {
            return Ok(run);
        }
        ask.restart = false;
    }
}

#[derive(Debug, Serialize)]
struct Began {
    check: String,
    job: JobId,
    output: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_by: Option<String>,
}

impl Render for Began {
    fn human(&self) -> String {
        let began = match &self.started_by {
            Some(whose) => format!(
                "waiting for the check {} that {whose} runs on the same files as job {}",
                self.check, self.job
            ),
            None => format!("started the check {} as job {}", self.check, self.job),
        };
        format!("{began}\noutput: {}", self.output.display())
    }
}

#[derive(Debug, Serialize)]
struct CalledOff {
    check: String,
    signal: i32,
    stopped: Vec<JobId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    left: Option<JobId>,
}

impl Render for CalledOff {
    fn human(&self) -> String {
        let what = match (self.stopped.first(), self.left) {
            (Some(job), _) => format!("stopped it: job {job} ends with no verdict"),
            (None, Some(job)) => {
                format!("ended its wait: job {job} goes on for another session")
            }
            (None, None) => String::from("ended its wait for room: nothing was started"),
        };
        format!("the check {}: signal {} {what}", self.check, self.signal)
    }
}

#[derive(Debug, Serialize)]
struct Answered {
    check: String,
    verdict: &'static str,
    job: Option<JobId>,
    exit_code: u8,
    in_words: String,
}

impl Answered {
    fn of(check: &str, run: &OwnerCheckRun) -> Answered {
        let (exit_code, in_words) = match run {
            OwnerCheckRun::AlreadyPassed { earlier, .. } => (
                0,
                format!(
                    "the check {check} was not run: {}. Its full output is in {}. To run it on these files anyway, add --restart.",
                    earlier.in_words(),
                    earlier.output.display()
                ),
            ),
            OwnerCheckRun::Ended(finished) => match &finished.judged {
                Judged::Pass => (0, finished.verdict_in_words()),
                Judged::Fail { .. } => (FAILED_EXIT, finished.in_words()),
                Judged::NoVerdict { why } => (
                    NO_VERDICT_EXIT,
                    format!("{}\n\nno verdict: {why}", finished.in_words().trim_end()),
                ),
            },
            OwnerCheckRun::WaitingForRoom { no_room, .. } => (
                NO_VERDICT_EXIT,
                format!(
                    "the check {check} gave no verdict and did not run: no room within {PATIENCE:#}: {no_room}"
                ),
            ),
            OwnerCheckRun::Running { .. } => (NO_VERDICT_EXIT, run.in_words()),
        };
        Answered {
            check: check.to_owned(),
            verdict: run.verdict(),
            job: run.job(),
            exit_code,
            in_words,
        }
    }
}

impl Render for Answered {
    fn human(&self) -> String {
        self.in_words.clone()
    }
}
