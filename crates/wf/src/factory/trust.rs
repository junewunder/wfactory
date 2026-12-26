use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use clap::FromArgMatches;
use harness_file::FILE;
use os::Process;
use serde::Serialize;

use super::Factory;
use super::git_hook::SET_BY_AN_AGENT_APP;
use super::harness_file::{line_to_type, read_file};
use super::saw::refuse_an_agent;
use crate::cli::{Global, TRUST, trust_command};
use crate::factories_here::KeptHere;
use crate::file_trust::{FileTrust, Stands};
use crate::output::{Output, Render};
use crate::person_command::person_says_yes;

const NOT_ANSWERED: &str = "nothing was answered, so nothing was accepted";

#[derive(Serialize)]
#[serde(transparent)]
struct Said(String);

impl Render for Said {
    fn human(&self) -> String {
        self.0.clone()
    }
}

fn agent_app_above() -> Option<&'static str> {
    if KeptHere::of_this_process().is_some_and(|kept| kept.of_a_test) {
        return None;
    }
    let above = Process::running(std::process::id())?.ancestors();
    let mut names = SET_BY_AN_AGENT_APP.iter().copied();
    names.find(|name| {
        above
            .iter()
            .any(|process| process.began_with_variable(name))
    })
}

fn refuse_all_but_a_person(top: &Path) -> anyhow::Result<()> {
    let line = line_to_type(top);
    let theirs = format!("The person runs this in a terminal of their own: {line}");
    refuse_an_agent(TRUST, &theirs)?;
    if let Some(name) = agent_app_above() {
        anyhow::bail!(
            "{TRUST} is for a person, and {name} is set in a process that started this one, as it is in what an agent app starts: nothing was accepted. {theirs}"
        );
    }
    anyhow::ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "{TRUST} is for a person in a terminal, and here its input or output is none: nothing was accepted. {theirs}"
    );
    Ok(())
}

impl Factory {
    pub(super) fn trust_command(&self) -> Option<clap::Command> {
        self.is_plain_wf().then(trust_command)
    }

    pub(super) fn is_trust_command(&self, matches: &clap::ArgMatches) -> bool {
        self.is_plain_wf() && matches.subcommand_name() == Some(TRUST)
    }

    pub(super) fn answer_trust(&self, matches: &clap::ArgMatches) -> anyhow::Result<ExitCode> {
        let global = Global::from_arg_matches(matches)?;
        let top = crate::logging::toplevel_by_files_or_git()
            .context("no git checkout here: run it inside the one whose file you mean")?;
        refuse_all_but_a_person(&top)?;
        let (text, file) = read_file(&top).map_err(anyhow::Error::msg)?;
        let out = Output::of(false);
        let mut trust = FileTrust::of(&top)?;
        trust.asks_the_remote_for_its_branch();
        if trust.stands(&text)? == Stands::Accepted && !trust.has_more_to_accept() {
            out.show(&Said(format!(
                "This version of {FILE} is accepted already."
            )))?;
            return Ok(ExitCode::SUCCESS);
        }
        out.show(&trust.asks(&text, &file)?)?;
        if !person_says_yes(out, NOT_ANSWERED)? {
            out.show(&Said(String::from("Nothing was accepted.")))?;
            return Ok(ExitCode::FAILURE);
        }
        crate::run(&global, TRUST, |_, _, _| {
            trust.accept(&text)?;
            out.show(&Said(String::from(
                "Accepted. A session that is open already has the checks, jobs, tools and guards once it is started again.",
            )))?;
            Ok(ExitCode::SUCCESS)
        })
    }
}
