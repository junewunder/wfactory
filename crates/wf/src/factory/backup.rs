use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use os::Os;

use super::Factory;
use crate::backup::Backup;
use crate::output::Output;

impl Factory {
    pub(super) fn back_up(
        &self,
        os: &dyn Os,
        into: &Path,
        state_dir: &Path,
        now: Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let root = crate::logging::main_checkout().context(
            "backup copies the commits of unfinished units, so run it inside the factory's git checkout",
        )?;
        let made = Backup {
            factory: &self.name,
            os,
            state_dir,
            root: &root,
            into: &std::path::absolute(into)?,
        }
        .make(now)?;
        out.show(&made)?;
        Ok(ExitCode::SUCCESS)
    }
}
