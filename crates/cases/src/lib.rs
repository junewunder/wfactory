mod git;
mod journal;
mod manifest;
mod materialize;
mod split;

use wf::clap::{ArgMatches, Command};
use wf::{CommandFn, Factory, Hand};

pub use materialize::{ASSIGNMENT_DIR, CASES_DIR, Materialized, REPO_DIR, materialize};
pub use split::{Split, Use, assigned_split, refuse_goals_on_both_sides};

struct Verb {
    command: fn() -> Command,
    run: CommandFn,
}

const VERBS: &[Verb] = &[Verb {
    command: materialize::command,
    run: materialize::run,
}];

pub fn register(factory: Factory) -> Factory {
    factory.command(command(), run)
}

fn command() -> Command {
    Command::new("case")
        .about("Work with past assignments frozen as cases, each named by a file cases/<id>.toml")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommands(VERBS.iter().map(|verb| (verb.command)()))
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let asked = matches.subcommand().and_then(|(name, matches)| {
        let verb = VERBS
            .iter()
            .find(|verb| (verb.command)().get_name() == name)?;
        Some((verb, matches))
    });
    match asked {
        Some((verb, matches)) => (verb.run)(matches, hand),
        None => anyhow::bail!("case needs a subcommand: see case --help"),
    }
}
