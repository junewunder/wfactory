use std::io::ErrorKind;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, bail};
use wf::Hand;
use wf::clap::{ArgMatches, Command};

use crate::manifest::Manifest;
use crate::materialize::{ID, id};
use crate::split::Use;
use crate::{CASES_DIR, GIVEN_FILE, Given, validate};

#[derive(Debug)]
pub struct Shown {
    pub title: String,
    pub given: Given,
}

pub(crate) fn command() -> Command {
    Command::new("show")
        .about("Print what the session of a materialized case was given, and what the journal does not hold of it")
        .long_about("Print given.json of a materialized case: the prompt, the prompt as sent, the inputs offered first, the checks and jobs offered, the time limit, the worker choice and the wf build of the attempt's first session. A field the journal does not hold is unknown, with the reason, and never filled from today's defaults.")
        .arg(id())
        .arg(Use::arg())
}

pub(crate) fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let Shown { title, given } = show(hand.root()?, hand.state_dir(), id, Use::asked(matches)?)?;
    hand.show(
        &format!("# {title} ({id})\n\n{}", given.in_words()),
        &serde_json::to_value(&given)?,
    )?;
    Ok(ExitCode::SUCCESS)
}

pub fn show(root: &Path, state_dir: &Path, id: &str, purpose: Use) -> anyhow::Result<Shown> {
    let manifest = Manifest::open(root, id, purpose)?;
    let given = read(state_dir, id, purpose)
        .with_context(|| format!("cannot show {} ({id})", manifest.title))?;
    Ok(Shown {
        title: manifest.title,
        given,
    })
}

fn read(state_dir: &Path, id: &str, purpose: Use) -> anyhow::Result<Given> {
    let case = state_dir.join(CASES_DIR).join(id);
    let path = case.join(GIVEN_FILE);
    let command = format!("case materialize {id} --use {}", purpose.name());
    let only_validated = validate::is_all_there_is_in(&case)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound && case.exists() && !only_validated => {
            bail!(
                "{} has no {GIVEN_FILE}: remove it and run {command} again",
                case.display()
            )
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            bail!("it is not materialized: run {command} first")
        }
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", path.display()));
        }
    };
    serde_json::from_str(&text)
        .with_context(|| format!("{} does not say what a session was given", path.display()))
}
