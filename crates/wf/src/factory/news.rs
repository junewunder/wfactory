use std::cell::RefCell;
use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;

use super::at::settle_or_warn;
use super::{Factory, SystemClock};
use crate::cli::NewsArgs;
use crate::commands::open_store;
use crate::output::Output;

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
    ) -> anyhow::Result<ExitCode> {
        std::fs::create_dir_all(state_dir)?;
        let now = clock();
        let mut store = open_store(state_dir, now)?;
        let settles = RefCell::new(open_store(state_dir, now)?);
        let settle = || settle_or_warn(&mut settles.borrow_mut());
        settle();
        out.show(&self.news_asked(args, &mut store, now, &settle)?)?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn news_asked(
        &self,
        args: &NewsArgs,
        store: &mut store::Store,
        now: Timestamp,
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
                &SystemClock,
                self.news_settings(),
                between_looks,
            ),
            (Some(wait), None) => crate::status::wait_for_news(
                store,
                after,
                wait,
                &SystemClock,
                self.news_settings(),
                between_looks,
            ),
            (None, _) => crate::status::read_news(store, after, now, self.news_settings()),
        }
    }
}
