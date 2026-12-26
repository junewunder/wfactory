use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use lane::{AnswerByEye, NeededByEye, SAW_COMMAND};
use serde::Serialize;

use super::Factory;
use super::git_hook::set_by_an_agent_app;
use crate::cli::{SawArgs, Seen};
use crate::output::{Output, Render};

#[derive(Serialize)]
struct Kept(NeededByEye);

impl Render for Kept {
    fn human(&self) -> String {
        format!(
            "Kept until a file under {} changes, whatever else does:\n{}",
            self.0.covers.join(", "),
            self.0.in_words()
        )
    }
}

fn refuse_an_agent() -> anyhow::Result<()> {
    match set_by_an_agent_app(|name| std::env::var_os(name)) {
        None => Ok(()),
        Some(name) => anyhow::bail!(
            "{SAW_COMMAND} is for a person, and {name} is set here, as it is in what an agent app starts: nothing was kept. A session cannot answer this check. It can tell the person what to look at, and the person answers in a terminal of their own"
        ),
    }
}

impl Factory {
    pub(super) fn refuse_an_agent_that_saw(
        &self,
        named: impl Fn() -> clap::Command,
        words: &[OsString],
    ) -> anyhow::Result<()> {
        if !words.iter().any(|word| word == SAW_COMMAND) {
            return Ok(());
        }
        let asked = self.asked(named(), &named, words.iter().cloned());
        match asked.is_ok_and(|matches| matches.subcommand_name() == Some(SAW_COMMAND)) {
            true => refuse_an_agent(),
            false => Ok(()),
        }
    }

    pub(super) fn saw(
        &self,
        args: &SawArgs,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let (scope, repo, mut store) = self.checks_of_this_checkout(state_dir, clock)?;
        let kept = scope.answer_by_eye(
            &mut store,
            clock(),
            &repo,
            &AnswerByEye {
                check: args.check.clone(),
                as_it_should_be: args.seen == Seen::Right,
                said: args.said.join(" "),
            },
        )?;
        out.show(&Kept(kept))?;
        Ok(ExitCode::SUCCESS)
    }
}
