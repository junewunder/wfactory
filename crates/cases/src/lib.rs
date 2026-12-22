mod check;
mod git;
mod given;
mod journal;
mod known;
mod manifest;
mod materialize;
mod named_results;
mod relay;
mod seal;
mod show;
mod split;
mod test_paths;
mod trial;
mod validate;

use std::process::ExitCode;

use wf::clap::{ArgMatches, Command};
use wf::{ExitCodeFn, Factory, Hand};

pub use check::{Candidate, Checked, check};
pub use given::{Field, GIVEN_FILE, Given};
pub use known::{known_title, refuse_held_out};
pub use materialize::{
    ASSIGNMENT_DIR, CASES_DIR, Materialized, REPO_DIR, materialize, materialize_at,
};
pub use show::{Shown, show};
pub use split::{Split, Use, assigned_split, refuse_goals_on_both_sides};
pub use trial::{Begun, Resumed, Trial, TrialEnded, begun};
pub use validate::{Expected, Run, Standing, VALIDITY_FILE, Validity, validate};

struct Verb {
    command: fn() -> Command,
    run: ExitCodeFn,
}

const VERBS: &[Verb] = &[
    Verb {
        command: materialize::command,
        run: materialize::run,
    },
    Verb {
        command: show::command,
        run: show::run,
    },
    Verb {
        command: check::command,
        run: check::run,
    },
    Verb {
        command: seal::command,
        run: seal::run,
    },
    Verb {
        command: validate::command,
        run: validate::run,
    },
];

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(command(), check::NO_VERDICT, run)
}

fn command() -> Command {
    Command::new("case")
        .about("Work with past assignments frozen as cases, each named by a file cases/<id>.toml")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommands(VERBS.iter().map(|verb| (verb.command)()))
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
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
