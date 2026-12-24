use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use os::Os;
use tracker::Acting;

use super::Factory;
use crate::cli::{DownArgs, GrantArgs, HoldArgs};
use crate::commands::open_store;
use crate::output::Output;

pub(super) fn resize(
    run: i64,
    (from, to): (u32, u32),
    acting: &Acting,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let mut store = open_store(state_dir, now)?;
    let resized =
        tracker::Runs::new(&mut store)
            .acting(acting)
            .resize(tracker::RunId(run), from, to, now)?;
    out.show(&crate::up::Resized(resized))?;
    Ok(ExitCode::SUCCESS)
}

pub(super) fn grant(
    args: &GrantArgs,
    acting: &Acting,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let mut store = open_store(state_dir, now)?;
    let mut runs = tracker::Runs::new(&mut store).acting(acting);
    match (args.run, args.action, &args.note) {
        (Some(run), Some(action), Some(note)) => {
            let granted = runs.grant(tracker::RunId(run), action, note, now)?;
            out.show(&crate::up::Granted(granted))?;
        }
        _ => out.show(&crate::up::GrantTable(runs.grants()?))?,
    }
    Ok(ExitCode::SUCCESS)
}

fn open_run(state_dir: &Path, now: Timestamp) -> anyhow::Result<tracker::RunId> {
    let mut store = open_store(state_dir, now)?;
    let run = tracker::Runs::new(&mut store).open_run()?;
    Ok(run.ok_or(tracker::Error::NoOpenRun)?.id)
}

pub(super) fn hold(
    args: &HoldArgs,
    acting: &Acting,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let run = open_run(state_dir, now)?;
    let until = args
        .length
        .map(|length| now.checked_add(length))
        .transpose()?;
    let held = lane::hold_by_hand(state_dir, run, acting, until, now)?;
    out.show(&crate::up::Held(held))?;
    Ok(ExitCode::SUCCESS)
}

pub(super) fn go_on(
    acting: &Acting,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let run = open_run(state_dir, now)?;
    let ended = lane::go_on(state_dir, run, acting, now)?;
    let holds = lane::claim_holds(state_dir, Some(run), now);
    out.show(&crate::up::GoneOn {
        ended,
        still_held: holds.by_up,
    })?;
    Ok(ExitCode::SUCCESS)
}

impl Factory {
    pub(super) fn down(
        &self,
        os: &dyn Os,
        args: &DownArgs,
        acting: &Acting,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        std::fs::create_dir_all(state_dir)?;
        let mut store = open_store(state_dir, clock())?;
        let run = tracker::Runs::new(&mut store)
            .acting(acting)
            .down(args.now, clock())?;
        let name = crate::up::keeper_name(&store)?;
        if let Err(error) = os.start_service(&name, false) {
            tracing::warn!(name: "down.keeper_not_started", why = %error, "down.keeper_not_started");
        }
        out.show(&crate::up::DownLine { run, now: args.now })?;
        Ok(ExitCode::SUCCESS)
    }
}
