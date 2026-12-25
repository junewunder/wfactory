use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use os::Os;
use tracker::Acting;

use super::Factory;
use crate::cli::{DownArgs, GrantArgs, HoldArgs};
use crate::commands::open_store;
use crate::output::Output;
use crate::up::{DownLine, FinishLine};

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
        finishing: holds.by_finish.is_some(),
    })?;
    Ok(ExitCode::SUCCESS)
}

fn copy_of_an_open_runs_state(
    state_dir: &Path,
) -> anyhow::Result<(tempfile::TempDir, store::Store)> {
    let live = state_dir.join(crate::commands::DATABASE_FILE);
    if !live.exists() {
        return Err(tracker::Error::NoOpenRun.into());
    }
    super::in_flight::copy_of_the_state(state_dir, &live)
}

pub(super) fn start_the_keeper(os: &dyn Os, store: &store::Store) -> anyhow::Result<()> {
    let name = crate::up::keeper_name(store)?;
    if let Err(error) = os.start_service(&name, false) {
        tracing::warn!(name: "down.keeper_not_started", why = %error, "down.keeper_not_started");
    }
    Ok(())
}

fn or_why_unread<T: Default, E: std::fmt::Display>(listed: Result<T, E>) -> (T, Option<String>) {
    match listed {
        Ok(units) => (units, None),
        Err(error) => {
            tracing::warn!(name: "down.in_flight_unread", why = %error, "down.in_flight_unread");
            (T::default(), Some(error.to_string()))
        }
    }
}

fn last_moment(args: &DownArgs, now: Timestamp) -> anyhow::Result<Option<Timestamp>> {
    let by = args
        .latest
        .map(|by| by.moment(now, &jiff::tz::TimeZone::system()))
        .transpose()?
        .flatten();
    if let Some(by) = by.filter(|by| *by <= now) {
        anyhow::bail!(
            "--latest {by} has passed: give a time to come, or use down without --once-landed"
        );
    }
    Ok(by)
}

pub(super) fn finish_previewed(
    args: &DownArgs,
    state_dir: &Path,
    now: Timestamp,
) -> anyhow::Result<FinishLine> {
    let by = last_moment(args, now)?;
    let (_dir, mut store) = copy_of_an_open_runs_state(state_dir)?;
    let runs = tracker::Runs::new(&mut store);
    let run = runs
        .open_run()?
        .ok_or(tracker::Error::NoOpenRun)?
        .asked_to_finish(by, now)?;
    Ok(FinishLine {
        to_finish: runs.to_finish(&run, now)?,
        run,
        dry_run: true,
        in_flight_unread: None,
    })
}

pub(super) fn finishes(
    os: &dyn Os,
    args: &DownArgs,
    acting: &Acting,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
) -> anyhow::Result<FinishLine> {
    std::fs::create_dir_all(state_dir)?;
    let mut store = open_store(state_dir, clock())?;
    let now = clock();
    let by = last_moment(args, now)?;
    let mut runs = tracker::Runs::new(&mut store).acting(acting);
    let run = runs.finish(by, now)?;
    let listed = runs.to_finish(&run, now);
    start_the_keeper(os, &store)?;
    let (to_finish, in_flight_unread) = or_why_unread(listed);
    Ok(FinishLine {
        run,
        dry_run: false,
        to_finish,
        in_flight_unread,
    })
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
        if args.once_landed {
            let line = if args.dry_run {
                finish_previewed(args, state_dir, clock())?
            } else {
                finishes(os, args, acting, state_dir, clock)?
            };
            out.show(&line)?;
            return Ok(ExitCode::SUCCESS);
        }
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
        let (_dir, mut store) = copy_of_an_open_runs_state(state_dir)?;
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
        start_the_keeper(os, &store)?;
        let (in_flight, in_flight_unread) = or_why_unread(listed);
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
