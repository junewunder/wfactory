use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use lane::{
    CheckRunner, Clock, HoldsBy, Judged, OwnerCheckRun, OwnerChecks, OwnerScope, Restart, RunAsk,
    SharedRun, StoppedOrLeft, Unanswered,
};
use serde::Serialize;

use super::{Factory, SystemClock};
use crate::checked_tree::{TreeChecked, TreeToCheck, TreeVerdict, run_the_checks};
use crate::cli::RunCheckArgs;
use crate::commands::open_store;
use crate::job::{ended_by_signal, ending_signals};
use crate::job_run::PATIENCE;
use crate::output::{Output, Render};
use crate::room_waits::RunnerParts;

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
        let parts = self.runner_parts(state_dir);
        let mut runner = parts.runner(&mut store, &*os, &clock);
        let scope = OwnerScope::new(checkout.clone(), self.owner_jobs.clone(), None)
            .where_no_job_is_started()
            .with_checks(self.owner_checks.clone());
        let run = run_to_its_end(&scope, &mut runner, args, out)?;
        let signal = clock.heard().filter(|_| {
            matches!(
                run,
                OwnerCheckRun::Running { .. } | OwnerCheckRun::WaitingForRoom { .. }
            )
        });
        if let Some(signal) = signal {
            let ended = scope.stop_or_leave_started(&mut runner)?;
            out.show(&CalledOff::of(&args.check, signal, run.job(), ended))?;
            return Ok(ended_by_signal(signal));
        }
        let mut answered = Answered::of(&args.check, &run);
        if let OwnerCheckRun::Ended(finished) = &run {
            let repo = self.repo(checkout);
            let since = scope.since_its_pass(runner.store, &repo, finished);
            let before = scope.failed_before(runner.store, &repo, finished);
            let words = [
                since.map(|since| since.in_words()),
                before.map(|before| before.in_words(None)),
            ];
            for more in words.into_iter().flatten() {
                answered.in_words = format!("{}\n\n{more}", answered.in_words.trim_end());
            }
        }
        out.show(&answered)?;
        Ok(ExitCode::from(answered.exit_code))
    }

    pub(crate) fn runner_parts(&self, state_dir: &Path) -> RunnerParts {
        let settings = self.settings("run-check", Vec::new());
        RunnerParts {
            state_dir: state_dir.to_path_buf(),
            passed_env: self.passed_env(),
            memory_reserve: settings.memory_reserve,
            slot_limits: settings.slot_limits.clone(),
            machine_file: settings.machine_file,
            stop_timeout: settings.stop_timeout,
            poll: settings.poll,
            room_poll: settings.room_poll,
            prepare: self.prepare,
            max_attempts: settings.max_attempts,
        }
    }

    fn refuse_an_unknown_check(&self, name: &str) -> anyhow::Result<()> {
        let names: Vec<String> = self
            .owner_checks
            .iter()
            .map(lane::OperatorCheck::name_to_ask_for)
            .collect();
        anyhow::ensure!(
            !names.is_empty(),
            "this factory names no check to run here: add one to its program with Factory::operator_check"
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

pub(crate) fn checked_to_the_end(
    asked: &TreeToCheck<'_>,
    scope: &OwnerScope,
    store: &mut store::Store,
    parts: &RunnerParts,
    repo: &lane::Repo,
) -> anyhow::Result<TreeChecked> {
    let clock = UntilASignal {
        signals: ending_signals()?,
        heard: Cell::new(None),
    };
    let os = jobs::job_runner()?;
    let mut runner = parts.runner(store, &*os, &clock);
    let (mut checks, mut unanswered) = (OwnerChecks::new(), Unanswered::new());
    loop {
        let heard = (&mut checks, &mut unanswered);
        let checked = run_the_checks(asked, scope, &mut runner, repo, PATIENCE, heard)?;
        if let Some(signal) = clock.heard() {
            scope.stop_or_leave_started(&mut runner)?;
            anyhow::bail!("signal {signal} ended the wait for the checks");
        }
        if !matches!(checked.verdict, TreeVerdict::StillRunning { .. }) {
            return Ok(checked);
        }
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
        restart: Restart::from(args.restart.then_some(true)),
    };
    loop {
        let run = scope
            .run_check_telling(runner, &ask, &mut checks, &mut unanswered, &|started| {
                shown.set(out.show(&Began {
                    check: args.check.clone(),
                    job: started.job.id,
                    output: started.job.spec.output.clone(),
                    started_by: started.shared.map(SharedRun::whose),
                }));
            })?
            .run;
        shown.replace(Ok(()))?;
        if !matches!(run, OwnerCheckRun::Running { .. }) || runner.clock.is_called_off() {
            return Ok(run);
        }
        ask.restart = Restart::Never;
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
    #[serde(skip_serializing_if = "Option::is_none")]
    already_ending: Option<JobId>,
}

impl CalledOff {
    fn of(check: &str, signal: i32, waited_for: Option<JobId>, ended: StoppedOrLeft) -> CalledOff {
        let is_left = |job: &JobId| ended.left_to_others.contains(job);
        CalledOff {
            check: check.to_owned(),
            signal,
            left: waited_for.filter(is_left),
            already_ending: waited_for.filter(|job| !is_left(job) && !ended.stopped.contains(job)),
            stopped: ended.stopped,
        }
    }
}

impl Render for CalledOff {
    fn human(&self) -> String {
        let what = match (self.stopped.first(), self.left, self.already_ending) {
            (Some(job), _, _) => format!("stopped it: job {job} ends with no verdict"),
            (None, Some(job), _) => {
                format!("ended its wait: job {job} goes on for another session")
            }
            (None, None, Some(job)) => {
                format!("ended its wait: job {job} had already ended or was already being stopped")
            }
            (None, None, None) => String::from("ended its wait for room: nothing was started"),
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
    #[serde(skip_serializing_if = "Option::is_none")]
    holds_by: Option<HoldsBy>,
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
            OwnerCheckRun::Running { .. }
            | OwnerCheckRun::NotReady { .. }
            | OwnerCheckRun::DidNotRun { .. } => (NO_VERDICT_EXIT, run.in_words()),
        };
        Answered {
            check: check.to_owned(),
            verdict: run.verdict(),
            job: run.job(),
            exit_code,
            in_words,
            holds_by: match run {
                OwnerCheckRun::AlreadyPassed { earlier, .. } => Some(earlier.holds_by),
                _ => None,
            },
        }
    }
}

impl Render for Answered {
    fn human(&self) -> String {
        self.in_words.clone()
    }
}

#[cfg(test)]
mod tests {
    use jobs::JobId;
    use lane::{EarlierRun, HoldsBy, OwnerCheckRun, StoppedOrLeft};

    use super::{Answered, CalledOff};
    use crate::output::Render;

    #[test]
    fn json_says_by_which_files_an_earlier_pass_holds() {
        for (holds_by, said) in [
            (HoldsBy::ExactFiles, "exact_files"),
            (HoldsBy::PackageFiles, "package_files"),
        ] {
            let run = OwnerCheckRun::AlreadyPassed {
                check: String::from("tests:b"),
                target: None,
                by_the_whole: false,
                earlier: EarlierRun {
                    unit: None,
                    job: JobId(1),
                    at: jiff::Timestamp::UNIX_EPOCH,
                    output: "/out".into(),
                    holds_by,
                },
            };
            let answered = serde_json::to_value(Answered::of("tests:b", &run)).unwrap();
            assert_eq!(answered["verdict"], "already_passed");
            assert_eq!(answered["holds_by"], said);
        }
    }

    #[test]
    fn a_check_called_off_says_its_job_goes_on_only_when_it_was_left_to_another_session() {
        let job = JobId(7);
        let ended = |stopped: &[JobId], left_to_others: &[JobId]| StoppedOrLeft {
            stopped: stopped.to_vec(),
            left_to_others: left_to_others.to_vec(),
        };
        for (waited_for, ended, says) in [
            (
                Some(job),
                ended(&[job], &[]),
                "stopped it: job 7 ends with no verdict",
            ),
            (
                Some(job),
                ended(&[], &[job]),
                "ended its wait: job 7 goes on for another session",
            ),
            (
                Some(job),
                ended(&[], &[]),
                "ended its wait: job 7 had already ended or was already being stopped",
            ),
            (
                None,
                ended(&[], &[]),
                "ended its wait for room: nothing was started",
            ),
        ] {
            let said = CalledOff::of("gate", 2, waited_for, ended).human();
            assert_eq!(said, format!("the check gate: signal 2 {says}"));
        }
    }
}
