use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use os::Os;
use tracker::Acting;

use super::Factory;
use crate::cli::{DownArgs, GrantArgs};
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
