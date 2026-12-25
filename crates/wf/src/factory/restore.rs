use std::process::ExitCode;

use anyhow::Context;
use os::Os;

use super::Factory;
use crate::cli::{Global, RestoreArgs};
use crate::output::Output;
use crate::restore::Restore;

impl Factory {
    pub(super) fn restore(
        &self,
        os: &dyn Os,
        args: &RestoreArgs,
        global: &Global,
    ) -> anyhow::Result<ExitCode> {
        let root = crate::logging::main_checkout().context(
            "restore brings the branches of the backup into a checkout, so run it inside the factory's git checkout",
        )?;
        let state_dir =
            std::path::absolute(crate::logging::state_dir(global.state_dir.as_deref())?)?;
        let restore = Restore {
            factory: &self.name,
            os,
            backup: &std::path::absolute(&args.dir)?,
            state_dir: &state_dir,
            root: &root,
            replace: args.replace,
            moved: args.moved,
        };
        let prepared = restore.prepare(crate::now())?;
        let mut settled = None;
        let code = crate::run_in(prepared.dir(), global, "restore", |_, clock, _| {
            settled = Some(restore.settle(&prepared, clock())?);
            Ok(ExitCode::SUCCESS)
        })?;
        let settled = settled.context("restore ended before the state was ready")?;
        Output::of(global.json).show(&restore.place(prepared, settled)?)?;
        Ok(code)
    }
}
