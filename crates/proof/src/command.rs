use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};
use rustix::io::Errno;
use rustix::process::{
    Pid, Signal, WaitOptions, kill_process_group, test_kill_process_group, waitpgid,
};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use wait_timeout::ChildExt;

use crate::git::POINTS_GIT_ELSEWHERE;

const LOOKS_FOR_SIGNALS_EVERY: Duration = Duration::from_millis(50);
const LOOKS_FOR_THE_GROUPS_END_EVERY: Duration = Duration::from_millis(5);
const LOOKS_FOR_THE_GROUPS_END: u32 = 2000;
const A_GROUP_OF_ITS_OWN: i32 = 0;

pub struct HeldSignals {
    signals: Signals,
    first: Option<Signal>,
}

impl HeldSignals {
    pub fn hold() -> anyhow::Result<HeldSignals> {
        Signals::new([SIGTERM, SIGINT, SIGHUP])
            .map(|signals| HeldSignals {
                signals,
                first: None,
            })
            .context("cannot hold back the signals that would end this before the tree is put back")
    }

    pub fn refuse_once_told_to_stop(&mut self) -> anyhow::Result<()> {
        self.arrived();
        match self.first {
            Some(signal) => bail!("{signal:?} arrived, so nothing more is run"),
            None => Ok(()),
        }
    }

    fn arrived(&mut self) -> Vec<Signal> {
        let arrived: Vec<Signal> = self
            .signals
            .pending()
            .filter_map(|signal| match signal {
                SIGTERM => Some(Signal::TERM),
                SIGINT => Some(Signal::INT),
                SIGHUP => Some(Signal::HUP),
                _ => None,
            })
            .collect();
        self.first = self.first.or(arrived.first().copied());
        arrived
    }
}

pub struct Ran {
    pub status: ExitStatus,
    pub timed_out: bool,
}

pub type Show = fn(&[u8]) -> std::io::Result<()>;

pub struct Finished {
    pub status: u8,
    pub stdout: String,
}

impl Finished {
    pub fn shown(&self) -> String {
        format!("the command exited with {}", self.status)
    }
}

pub fn status_of(
    dir: &Path,
    command: &[OsString],
    signals: &mut HeldSignals,
) -> anyhow::Result<u8> {
    exit_status(asked_in(dir, command)?, signals)
}

pub fn finished(
    dir: &Path,
    command: &[OsString],
    signals: &mut HeldSignals,
    show: Show,
) -> anyhow::Result<Finished> {
    let mut asked = asked_in(dir, command)?;
    let kept = kept_output()?;
    asked.stdout(kept.try_clone().context("cannot share the output file")?);
    let status = exit_status(asked, signals);
    let stdout = read_back(kept)?;
    show(&stdout).context("cannot show the command's output")?;
    Ok(Finished {
        status: status?,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
    })
}

fn asked_in(dir: &Path, command: &[OsString]) -> anyhow::Result<Command> {
    let Some((program, args)) = command.split_first() else {
        bail!("there is no command to run: give one after --");
    };
    let mut asked = Command::new(program);
    asked.args(args).current_dir(dir);
    Ok(asked)
}

fn exit_status(asked: Command, signals: &mut HeldSignals) -> anyhow::Result<u8> {
    let program = asked.get_program().to_owned();
    let status = run_to_its_end(asked, None, signals)?.status;
    match status.code().map(u8::try_from) {
        Some(Ok(code)) => Ok(code),
        _ => bail!(
            "{} ended with {status}, which is no exit status to pass on",
            program.display()
        ),
    }
}

pub fn output_of(
    dir: &Path,
    command: &[OsString],
    signals: &mut HeldSignals,
) -> anyhow::Result<(ExitStatus, Vec<u8>)> {
    let mut asked = asked_in(dir, command)?;
    let kept = kept_output()?;
    asked
        .stdout(kept.try_clone()?)
        .stderr(kept.try_clone()?)
        .env("CARGO_TERM_COLOR", "never");
    let status = run_to_its_end(asked, None, signals)?.status;
    Ok((status, read_back(kept)?))
}

fn kept_output() -> anyhow::Result<File> {
    tempfile::tempfile().context("cannot make a file for the command's output")
}

fn read_back(mut kept: File) -> anyhow::Result<Vec<u8>> {
    let mut output = Vec::new();
    kept.rewind()
        .and_then(|()| kept.read_to_end(&mut output))
        .context("cannot read the command's output")?;
    Ok(output)
}

pub fn run_to_its_end(
    asked: Command,
    limit: Option<Duration>,
    signals: &mut HeldSignals,
) -> anyhow::Result<Ran> {
    run_with_input_to_its_end(asked, Stdio::null(), limit, signals)
}

pub fn run_with_input_to_its_end(
    mut asked: Command,
    input: Stdio,
    limit: Option<Duration>,
    signals: &mut HeldSignals,
) -> anyhow::Result<Ran> {
    let program = asked.get_program().to_owned();
    let shown = program.display();
    if let Some(signal) = signals.arrived().first() {
        bail!("{signal:?} arrived before {shown} was started");
    }
    for variable in POINTS_GIT_ELSEWHERE {
        asked.env_remove(variable);
    }
    let mut child = asked
        .stdin(input)
        .process_group(A_GROUP_OF_ITS_OWN)
        .spawn()
        .with_context(|| format!("cannot start {shown}"))?;
    let group = Pid::from_child(&child);
    let mut interrupted = None;
    let waited = wait(&mut child, group, limit, signals, &mut interrupted);
    let ended = end_group(group);
    let ran = waited.with_context(|| format!("cannot wait for {shown}"))?;
    let status = ran.status;
    ended.with_context(|| {
        format!("{shown} ended with {status}, but processes it started could not be ended")
    })?;
    if let Some(signal) = interrupted.or_else(|| signals.arrived().pop()) {
        bail!("{signal:?} interrupted {shown}, which ended with {status}");
    }
    Ok(ran)
}

fn wait(
    child: &mut Child,
    group: Pid,
    limit: Option<Duration>,
    signals: &mut HeldSignals,
    interrupted: &mut Option<Signal>,
) -> std::io::Result<Ran> {
    let began = os::call_began();
    loop {
        let left = limit.map(|limit| limit.saturating_sub(began.elapsed()));
        let look_after = left.map_or(LOOKS_FOR_SIGNALS_EVERY, |left| {
            left.min(LOOKS_FOR_SIGNALS_EVERY)
        });
        if let Some(status) = child.wait_timeout(look_after)? {
            return Ok(Ran {
                status,
                timed_out: false,
            });
        }
        if left.is_some_and(|left| left.is_zero()) {
            let _ = kill_process_group(group, Signal::KILL);
            return Ok(Ran {
                status: child.wait()?,
                timed_out: true,
            });
        }
        for signal in signals.arrived() {
            let _ = kill_process_group(group, signal);
            *interrupted = Some(signal);
        }
    }
}

fn end_group(group: Pid) -> anyhow::Result<()> {
    let _ = kill_process_group(group, Signal::KILL);
    for _ in 0..LOOKS_FOR_THE_GROUPS_END {
        while let Ok(Some(_)) = waitpgid(group, WaitOptions::NOHANG) {}
        if test_kill_process_group(group) == Err(Errno::SRCH) {
            return Ok(());
        }
        std::thread::sleep(LOOKS_FOR_THE_GROUPS_END_EVERY);
    }
    bail!(
        "process group {} is still there after SIGKILL, so it may yet write to the tree: end it, then check the tree with git status",
        group.as_raw_nonzero()
    )
}
