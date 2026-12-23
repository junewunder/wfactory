mod asked;
mod check;
mod cut;
mod evidence;
mod fingerprint;
mod git;
mod given;
mod journal;
mod known;
mod linked;
mod manifest;
mod materialize;
mod named_results;
mod pack;
mod relay;
mod removal;
mod seal;
mod show;
mod split;
mod synthetic;
mod test_paths;
mod trial;

use std::process::ExitCode;

use wf::clap::{ArgMatches, Command};
use wf::{ExitCodeFn, Factory, Hand};

pub use asked::{Asked, RecordedAnswer, Reply};
pub use check::{Candidate, Checked, check};
pub use cut::{Cut, CutCase, cut};
pub use evidence::keep_only_evidence;
pub use given::{Field, GIVEN_FILE, Given};
pub use known::{known_title, recorded_answer, refuse_held_out, sealed_paths, trial_gate};
pub use linked::{Linked, LinkedIssue, Listed, Parent};
pub use materialize::{
    ASSIGNMENT_DIR, CASES_DIR, Materialized, REPO_DIR, materialize, materialize_at,
    materialize_from, record,
};
pub use pack::{GIVEN_CHECKSUM_FILE, Packed, pack};
pub use show::{Shown, show};
pub use split::{Split, Use, assigned_split, refuse_goals_on_both_sides};
pub use trial::{Begun, Resumed, Trial, TrialEnded, begun};

struct Verb {
    command: fn() -> Command,
    run: ExitCodeFn,
}

const VERBS: &[Verb] = &[
    Verb {
        command: cut::command,
        run: cut::run,
    },
    Verb {
        command: materialize::command,
        run: materialize::run,
    },
    Verb {
        command: pack::command,
        run: pack::run,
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
];

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(command(), check::NO_VERDICT, run)
}

fn command() -> Command {
    Command::new("case")
        .about("Work with cases, each a past assignment frozen or a synthetic one, named by a file cases/<id>.toml")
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
