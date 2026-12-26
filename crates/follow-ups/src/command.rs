use std::path::PathBuf;

use clap::{ArgMatches, Command, FromArgMatches, Subcommand};
use wf::report::checkout::read_checkout;
use wf::{Factory, Hand, UnitName, json};

use crate::collect::{Collected, collect};
use crate::kept;

#[derive(Subcommand)]
enum FollowUps {
    #[command(
        about = "Keep each message typed after a session's first tool call, with the calls just before it and the unit held at the time",
        after_help = "Reads Claude Code's transcripts and the factory's session log and writes only to follow-ups/ in the state directory, one JSON record a line. Nothing runs this on a schedule and nothing reads the records into a prompt. What was typed before a session's first tool call is its request and is left out. So are headless sessions, subagents and messages marked as sent by a program. Only holds that ended with a submit get a unit attached. Collecting again adds new messages, fills in units for sessions that have since submitted and keeps the records of transcripts since deleted. Passwords and tokens wf knows by their shape, their name or an ignored .env file of the checkout are written as (hidden). Others stay, unusual quoting can leave a part of one readable, and so does everything in records kept before, so the file is not fit to share. facts forget removes a session's records, and a forgotten session is not collected again."
    )]
    Collect {
        #[arg(
            long,
            value_name = "DIR",
            required_unless_present = "checkout",
            help = "Read the .jsonl transcripts in this folder and every folder below it, such as one project's folder under ~/.claude/projects. Give it again for each further folder; a file in two of them is read once"
        )]
        transcripts: Vec<PathBuf>,
        #[arg(
            long,
            value_name = "DIR",
            help = "Read the transcripts of the git checkout at this directory and of each of its worktrees, removed ones too, as report tools --checkout does, and say which folders were read and which may belong here; --transcripts adds more folders"
        )]
        checkout: Option<PathBuf>,
    },
    #[command(about = "Show when follow-ups were typed while a session held a unit")]
    List {
        #[arg(
            long,
            value_name = "UNIT",
            help = "The unit whose follow-ups to list: its id, its key, OWNER/REPO#N or issue:N"
        )]
        unit: UnitName,
    },
}

pub fn register(factory: Factory) -> Factory {
    let command = Command::new("follow-ups")
        .about("What a person typed after an agent had started, kept as private data")
        .subcommand_required(true)
        .arg_required_else_help(true);
    factory.command(FollowUps::augment_subcommands(command), run)
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    match FollowUps::from_arg_matches(matches)? {
        FollowUps::Collect {
            transcripts,
            checkout,
        } => {
            let state_dir = hand.state_dir();
            let (checkout, folders) = match checkout {
                Some(checkout) => {
                    let (found, folders) = read_checkout(Some(state_dir), &checkout, &transcripts)?;
                    (Some(found), folders)
                }
                None => (None, transcripts),
            };
            let collected = Collected {
                checkout,
                ..collect(&folders, state_dir)?
            };
            hand.show(&collected.human(), &serde_json::to_value(&collected)?)
        }
        FollowUps::List { unit } => {
            let unit = hand.unit_named(&unit)?;
            let (title, times) = kept::for_unit(hand.state_dir(), unit)?;
            let title = match title {
                Some(title) => title,
                None => hand.tracker().show(unit)?.0.title,
            };
            let mut lines = vec![format!("{title} ({unit})")];
            lines.extend(times.iter().map(ToString::to_string));
            hand.show(
                &lines.join("\n"),
                &json!({"unit": unit, "title": title, "times": times}),
            )
        }
    }
}
