use std::cell::RefCell;
use std::path::Path;
use std::process::ExitCode;

use jiff::{SignedDuration, Timestamp};
use lane::Clock;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, getppid};

use super::at::settle_or_warn;
use super::{Factory, SystemClock};
use crate::cli::NewsArgs;
use crate::commands::open_store;
use crate::output::Output;

struct UntilReaderLeaves {
    parent: Option<Pid>,
}

fn reader_left_within(duration: SignedDuration) -> rustix::io::Result<bool> {
    let stdout = std::io::stdout();
    let mut output = [PollFd::new(&stdout, PollFlags::empty())];
    let timeout =
        Timespec::try_from(duration.unsigned_abs()).map_err(|_| rustix::io::Errno::INVAL)?;
    poll(&mut output, Some(&timeout))?;
    Ok(output[0]
        .revents()
        .intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL))
}

impl Clock for UntilReaderLeaves {
    fn now(&self) -> Timestamp {
        SystemClock.now()
    }

    fn awake(&self) -> SignedDuration {
        SystemClock.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        if reader_left_within(duration).is_err() {
            SystemClock.sleep(duration);
        }
    }

    fn is_called_off(&self) -> bool {
        getppid() != self.parent || reader_left_within(SignedDuration::ZERO).unwrap_or(false)
    }
}

pub(super) fn attend(
    name: &str,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    std::fs::create_dir_all(state_dir)?;
    let now = clock();
    let mut store = open_store(state_dir, now)?;
    let attends = tracker::Attendance::new(&mut store).attend(name, now)?;
    out.show(&crate::status::AttendsShown(attends))?;
    Ok(ExitCode::SUCCESS)
}

impl Factory {
    pub(super) fn news_settings(&self) -> crate::status::NewsSettings<'_> {
        crate::status::NewsSettings {
            tiers: &self.news_tiers,
            posts_questions: self.posts_questions(),
        }
    }

    pub(super) fn news(
        &self,
        args: &NewsArgs,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
        parent: Option<Pid>,
    ) -> anyhow::Result<ExitCode> {
        let reader = UntilReaderLeaves { parent };
        let cancelled = || args.wait.is_some() && reader.is_called_off();
        if cancelled() {
            return Ok(ExitCode::SUCCESS);
        }
        std::fs::create_dir_all(state_dir)?;
        let now = clock();
        let mut store = open_store(state_dir, now)?;
        let settles = RefCell::new(open_store(state_dir, now)?);
        let settle = || settle_or_warn(&mut settles.borrow_mut());
        settle();
        let shown = self.news_asked(args, &mut store, now, &reader, &settle)?;
        if args.wait.is_none() {
            out.show(&shown)?;
        } else if !cancelled() {
            out.show_if_still_reading(&shown)?;
        }
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn news_asked(
        &self,
        args: &NewsArgs,
        store: &mut store::Store,
        now: Timestamp,
        clock: &dyn Clock,
        between_looks: &dyn Fn(),
    ) -> anyhow::Result<crate::status::NewsShown> {
        let after = match args.since {
            Some(since) => Some(crate::status::cursor_since(store, since, now)?),
            None => args.after,
        };
        if let Some(upto) = args.upto {
            let upto = upto
                .at(now, &jiff::tz::TimeZone::system())
                .map_err(anyhow::Error::msg)?;
            return crate::status::read_news_up_to(store, after, upto, now, self.news_settings());
        }
        let after = match after {
            Some(after) => after,
            None => match tracker::Runs::new(store).open_run()? {
                Some(run) => tracker::Cursor::before(store.sql()?, run.started_at)?,
                None => tracker::Cursor::START,
            },
        };
        match (args.wait, &args.attended_by) {
            (Some(wait), Some(name)) => crate::status::wait_for_news_as(
                store,
                name,
                after,
                wait,
                clock,
                self.news_settings(),
                between_looks,
            ),
            (Some(wait), None) => crate::status::wait_for_news(
                store,
                after,
                wait,
                clock,
                self.news_settings(),
                between_looks,
            ),
            (None, _) => crate::status::read_news(store, after, now, self.news_settings()),
        }
    }
}
