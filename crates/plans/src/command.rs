use std::process::ExitCode;

use clap::{ArgMatches, Args, Command, FromArgMatches};
use wf::Handler::{WithStore, WithoutStore};
use wf::{Factory, Hand, json};

use crate::file::{FOLDER, names_in, path_of, text_of};
use crate::plan::{Mistake, Plan};
use crate::shown::Shown;

pub const NAME: &str = "plan";
const SHOW: &str = "show";
const CHECK: &str = "check";
const FAILED: u8 = 1;
const FORM: &str = "A plan is plans/NAME.toml, read as it stands in this checkout. It has goal, one sentence, and one [[step]] after another, in order. A step has title, needs (the titles of the earlier steps that must be done first) and one of:

  done_when = { check = \"NAME\" }  the check passes on the tip of the default branch
  done_when = { closed = 12 }     the issue or pull request is closed
  done_when = { merged = 12 }     the pull request is merged
  done_when = { path = \"PATH\" }   the path exists on that tip
  by_hand = {}                    only a person can judge it, and nobody has yet
  by_hand = { who = \"NAME\", when = 2026-01-31 }

No key says that a step is done.";

#[derive(Args)]
struct Show {
    #[arg(value_name = "NAME", help = "The plan plans/NAME.toml")]
    name: String,
}

#[derive(Args)]
struct Check {
    #[arg(
        value_name = "NAME",
        help = "The plan plans/NAME.toml. Without it, every plan"
    )]
    name: Option<String>,
}

pub fn register(factory: Factory) -> Factory {
    factory.subcommands(
        Command::new(NAME).about("Plans for work over many sessions, whose steps nobody ticks"),
        FAILED,
        [
            (
                Show::augment_args(
                    Command::new(SHOW)
                        .about("Work out which steps of a plan are done, and which can be started")
                        .after_help(format!("{FORM}\n\nIt asks the repository, the verdicts in the state directory and GitHub each time, and keeps nothing. A step is not known when GitHub does not answer, and not checked when its check has no verdict on the tip. A step can be started once every step it needs is done. It starts no work.")),
                ),
                WithStore(show),
            ),
            (
                Check::augment_args(
                    Command::new(CHECK)
                        .about("Name each mistake in a plan's file, with its fix")
                        .after_help(format!("{FORM}\n\nIt reads the files alone, and exits with 1 if one has a mistake.")),
                ),
                WithoutStore(check),
            ),
        ],
    )
}

fn show(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let Show { name } = Show::from_arg_matches(matches)?;
    let text = text_of(hand.root()?, &name)?;
    let plan = Plan::read(&text, hand.operator_checks()).map_err(|mistakes| {
        anyhow::anyhow!("{}", listed(&path_of_plan(&name), &mistakes).join("\n"))
    })?;
    let shown = Shown::of(plan, hand)?;
    hand.show(&shown.human(), &serde_json::to_value(&shown)?)?;
    Ok(ExitCode::SUCCESS)
}

fn check(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let root = hand.root()?;
    let names = match Check::from_arg_matches(matches)?.name {
        Some(name) => vec![name],
        None => names_in(root)?,
    };
    if names.is_empty() {
        hand.show(&format!("There is no plan in {FOLDER}/."), &json!([]))?;
        return Ok(ExitCode::SUCCESS);
    }
    let mut lines = Vec::new();
    let mut plans = Vec::new();
    let mut code = ExitCode::SUCCESS;
    for name in names {
        let path = path_of_plan(&name);
        let mistakes = Plan::read(&text_of(root, &name)?, hand.operator_checks())
            .err()
            .unwrap_or_default();
        if mistakes.is_empty() {
            lines.push(format!("{path}: no mistakes"));
        } else {
            code = ExitCode::from(FAILED);
            lines.extend(listed(&path, &mistakes));
        }
        plans.push(json!({ "file": path, "mistakes": mistakes }));
    }
    hand.show(&lines.join("\n"), &json!(plans))?;
    Ok(code)
}

fn path_of_plan(name: &str) -> String {
    path_of(name).map_or_else(|_| name.to_owned(), |path| path.display().to_string())
}

fn listed(path: &str, mistakes: &[Mistake]) -> Vec<String> {
    mistakes
        .iter()
        .map(|mistake| format!("{path}: {mistake}"))
        .collect()
}
