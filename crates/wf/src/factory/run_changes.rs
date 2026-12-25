use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use os::Os;
use tracker::Acting;

use super::Factory;
use crate::cli::{DownArgs, GrantArgs, HoldArgs};
use crate::commands::open_store;
use crate::output::Output;
use crate::up::DownLine;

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

fn open_run(state_dir: &Path, now: Timestamp) -> anyhow::Result<tracker::Run> {
    let mut store = open_store(state_dir, now)?;
    let run = tracker::Runs::new(&mut store).open_run()?;
    Ok(run.ok_or(tracker::Error::NoOpenRun)?)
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
    let held = lane::hold_by_hand(state_dir, run.id, acting, until, now)?;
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
    let ended = lane::go_on(state_dir, run.id, acting, now)?;
    let holds = lane::claim_holds(state_dir, Some(&run), now, &jiff::tz::TimeZone::system());
    out.show(&crate::up::GoneOn {
        ended,
        still_held: holds.by_up,
        outside_hours: holds.by_hours,
    })?;
    Ok(ExitCode::SUCCESS)
}

impl Factory {
    pub(super) fn answers_down(
        &self,
        args: &DownArgs,
        acting: &Acting,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        self.down(&crate::up::systemd(), args, acting, state_dir, clock, out)
    }

    pub(super) fn down(
        &self,
        os: &dyn Os,
        args: &DownArgs,
        acting: &Acting,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let line = if args.dry_run {
            self.down_previewed(args, state_dir, clock())?
        } else {
            self.downed(os, args, acting, state_dir, clock)?
        };
        out.show(&line)?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn down_previewed(
        &self,
        args: &DownArgs,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<DownLine> {
        let live = state_dir.join(crate::commands::DATABASE_FILE);
        if !live.exists() {
            return Err(tracker::Error::NoOpenRun.into());
        }
        let (_dir, mut store) = super::in_flight::copy_of_the_state(state_dir, &live)?;
        let run = tracker::Runs::new(&mut store)
            .open_run()?
            .ok_or(tracker::Error::NoOpenRun)?
            .downed(args.grace_given(), now);
        Ok(DownLine {
            in_flight: lane::units_at_down(&mut store, self.scoped.as_ref(), &run, now)?,
            in_flight_unread: None,
            run,
            now: args.now,
            dry_run: true,
            at: now,
        })
    }

    pub(super) fn downed(
        &self,
        os: &dyn Os,
        args: &DownArgs,
        acting: &Acting,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
    ) -> anyhow::Result<DownLine> {
        std::fs::create_dir_all(state_dir)?;
        let mut store = open_store(state_dir, clock())?;
        let now = clock();
        let run = tracker::Runs::new(&mut store)
            .acting(acting)
            .down(args.grace_given(), now)?;
        let listed = lane::units_at_down(&mut store, self.scoped.as_ref(), &run, now);
        let name = crate::up::keeper_name(&store)?;
        if let Err(error) = os.start_service(&name, false) {
            tracing::warn!(name: "down.keeper_not_started", why = %error, "down.keeper_not_started");
        }
        let (in_flight, in_flight_unread) = match listed {
            Ok(units) => (units, None),
            Err(error) => {
                tracing::warn!(name: "down.in_flight_unread", why = %error, "down.in_flight_unread");
                (Vec::new(), Some(error.to_string()))
            }
        };
        Ok(DownLine {
            run,
            now: args.now,
            dry_run: false,
            in_flight,
            in_flight_unread,
            at: now,
        })
    }
}
