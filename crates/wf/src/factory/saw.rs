use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use lane::{AnswerByEye, NeededByEye, RUN_BY_PERSON_COMMAND, SAW_COMMAND, SETTLE_FINDING};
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

const FOR_A_PERSON: &[(&str, &str)] = &[
    (
        SAW_COMMAND,
        "A session cannot answer this check. It can tell the person what to look at, and the person answers in a terminal of their own",
    ),
    (
        SETTLE_FINDING,
        "A session cannot settle a finding. It can say with its tool review_findings that it fixed or disputes one, and a later review settles it, or a person in a terminal of their own",
    ),
    (
        RUN_BY_PERSON_COMMAND,
        "Nothing ran either. A session cannot run what it asked a person to run. It can show the person this command, and they run it in a terminal of their own",
    ),
];

pub(super) fn refuse_an_agent(command: &str, instead: &str) -> anyhow::Result<()> {
    match set_by_an_agent_app(|name| std::env::var_os(name)) {
        None => Ok(()),
        Some(name) => anyhow::bail!(
            "{command} is for a person, and {name} is set here, as it is in what an agent app starts: nothing was kept. {instead}"
        ),
    }
}

impl Factory {
    pub(super) fn refuse_an_agent_a_persons_command(
        &self,
        named: impl Fn() -> clap::Command,
        words: &[OsString],
    ) -> anyhow::Result<()> {
        if !FOR_A_PERSON
            .iter()
            .any(|(command, _)| words.iter().any(|word| word == command))
        {
            return Ok(());
        }
        let Ok(matches) = self.asked(named(), &named, words.iter().cloned()) else {
            return Ok(());
        };
        let asked = FOR_A_PERSON
            .iter()
            .find(|(command, _)| matches.subcommand_name() == Some(command));
        asked.map_or(Ok(()), |(command, instead)| {
            refuse_an_agent(command, instead)
        })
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
