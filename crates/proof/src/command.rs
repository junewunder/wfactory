use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};
use rustix::process::{Pid, Signal, kill_process_group};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use wait_timeout::ChildExt;

use crate::git::POINTS_GIT_ELSEWHERE;

const LOOKS_FOR_SIGNALS_EVERY: Duration = Duration::from_millis(50);
const A_GROUP_OF_ITS_OWN: i32 = 0;

pub struct HeldSignals(Signals);

impl HeldSignals {
    pub fn hold() -> anyhow::Result<HeldSignals> {
        Signals::new([SIGTERM, SIGINT, SIGHUP])
            .map(HeldSignals)
            .context("cannot hold back the signals that would end this before the tree is put back")
    }

    fn arrived(&mut self) -> Vec<Signal> {
        self.0
            .pending()
            .filter_map(|signal| match signal {
                SIGTERM => Some(Signal::TERM),
                SIGINT => Some(Signal::INT),
                SIGHUP => Some(Signal::HUP),
                _ => None,
            })
            .collect()
    }
}

pub fn status_of(
    dir: &Path,
    command: &[OsString],
    signals: &mut HeldSignals,
) -> anyhow::Result<u8> {
    let Some((program, args)) = command.split_first() else {
        bail!("there is no command to run: give one after --");
    };
    let shown = program.display();
    if let Some(signal) = signals.arrived().first() {
        bail!("{signal:?} arrived before {shown} was started");
    }
    let mut asked = Command::new(program);
    for variable in POINTS_GIT_ELSEWHERE {
        asked.env_remove(variable);
    }
    let mut child = asked
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .process_group(A_GROUP_OF_ITS_OWN)
        .spawn()
        .with_context(|| format!("cannot start {shown}"))?;
    let group = Pid::from_child(&child);
    let mut interrupted = None;
    let status = loop {
        if let Some(status) = child
            .wait_timeout(LOOKS_FOR_SIGNALS_EVERY)
            .with_context(|| format!("cannot wait for {shown}"))?
        {
            break status;
        }
        for signal in signals.arrived() {
            let _ = kill_process_group(group, signal);
            interrupted = Some(signal);
        }
    };
    if let Some(signal) = interrupted.or_else(|| signals.arrived().pop()) {
        bail!("{signal:?} interrupted {shown}, which ended with {status}");
    }
    match status.code().map(u8::try_from) {
        Some(Ok(code)) => Ok(code),
        _ => bail!("{shown} ended with {status}, which is no exit status to pass on"),
    }
}
