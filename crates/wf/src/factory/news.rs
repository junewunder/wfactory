use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;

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
        if let Some(upto) = args.upto {
            let upto = upto
                .at(now, &jiff::tz::TimeZone::system())
                .map_err(anyhow::Error::msg)?;
            out.show(&crate::status::read_news_up_to(
                &store,
                args.after,
                upto,
                now,
                &self.news_tiers,
            )?)?;
            return Ok(ExitCode::SUCCESS);
        }
        let after = match args.after {
            Some(after) => after,
            None => match tracker::Runs::new(&mut store).open_run()? {
                Some(run) => tracker::Cursor::before(store.sql()?, run.started_at)?,
                None => tracker::Cursor::START,
            },
        };
        let shown = match (args.wait, &args.attended_by) {
            (Some(wait), Some(name)) => crate::status::wait_for_news_as(
                &mut store,
                name,
                after,
                wait,
                &SystemClock,
                &self.news_tiers,
            )?,
            (Some(wait), None) => {
                crate::status::wait_for_news(&store, after, wait, &SystemClock, &self.news_tiers)?
            }
            (None, _) => crate::status::read_news(&store, after, now, &self.news_tiers)?,
        };
        out.show(&shown)?;
        Ok(ExitCode::SUCCESS)
    }
}
