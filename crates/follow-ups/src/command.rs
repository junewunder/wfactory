use std::path::PathBuf;

use clap::{ArgMatches, Command, FromArgMatches, Subcommand, ValueEnum};
use wf::report::checkout::read_checkout;
use wf::{Factory, Hand, UnitName, json};

use crate::collect::{Collected, collect};
use crate::kept;
use crate::label::{By, Kind, label, merge};
use crate::pile::{Next, Rules, Wanted};
use crate::rule::Rule;

const SHOWN_AT_ONCE: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum KindGiven {
    #[value(help = "The person says the agent did something wrong or left something out")]
    Correction,
    #[value(help = "Further work, or a question")]
    NewRequest,
    #[value(help = "A reply to what the agent asked")]
    Answer,
    #[value(help = "Anything else, such as thanks or go on")]
    Other,
}

impl KindGiven {
    fn with(self, rule: Option<Rule>) -> anyhow::Result<Kind> {
        Ok(match (self, rule) {
            (KindGiven::Correction, Some(rule)) => Kind::Correction { rule },
            (KindGiven::NewRequest, None) => Kind::NewRequest,
            (KindGiven::Answer, None) => Kind::Answer,
            (KindGiven::Other, None) => Kind::Other,
            (KindGiven::Correction, None) => anyhow::bail!("a correction needs --rule"),
            (_, Some(_)) => anyhow::bail!("only a correction has a rule: leave out --rule"),
        })
    }
}

#[derive(Subcommand)]
enum FollowUps {
    #[command(
        about = "Keep each message typed after a session's first tool call, with the calls just before it and the unit held at the time",
        after_help = "Reads Claude Code's transcripts and the factory's session log and writes only to follow-ups/ in the state directory, one JSON record a line. Nothing runs this on a schedule and only follow-ups next prints them. What was typed before a session's first tool call is its request and is left out. So are headless sessions, subagents and messages marked as sent by a program. Only holds that ended with a submit get a unit attached. Collecting again adds new messages, fills in units for sessions that have since submitted and keeps the records of transcripts since deleted. Passwords and tokens wf knows by their shape, their name or an ignored .env file of the checkout are written as (hidden). Others stay, unusual quoting can leave a part of one readable, and so does everything in records kept before, so the file is not fit to share. facts forget removes a session's records, and a forgotten session is not collected again."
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
    #[command(
        about = "Show a few follow-ups that have no label yet, with the calls before each and the rules so far",
        after_help = "For an agent asked to label them with follow-ups label, or for a person. Nothing is kept or sent. The input of a long call is cut short here and whole with --json."
    )]
    Next {
        #[arg(
            long,
            value_name = "N",
            default_value_t = SHOWN_AT_ONCE,
            help = "How many to show at most"
        )]
        count: usize,
        #[arg(
            long,
            help = "Show those an agent labelled and no person has yet, with their labels. A person who labels one again, the same or otherwise, has checked it"
        )]
        to_check: bool,
    },
    #[command(
        about = "Say what kind of message a follow-up is, and for a correction the rule behind it",
        after_help = "Label it again to change the label. Labels are kept in follow-ups/ in the state directory, beside the records. collect leaves them, and facts forget removes a session's labels with its records.\n\nA label says whether an agent or a person gave it, and an agent cannot change a person's. A label counts as an agent's where a variable is set that an agent app sets for what it starts, such as CLAUDECODE or CODEX_THREAD_ID. That stops a session that follows its instructions, not one that clears its environment."
    )]
    Label {
        #[arg(value_name = "ID", help = "The follow-up, as follow-ups next shows it")]
        id: String,
        #[arg(value_name = "KIND", value_enum, help = "What the message is")]
        kind: KindGiven,
        #[arg(
            long,
            value_name = "SENTENCE",
            required_if_eq("kind", "correction"),
            help = "What to do or not to do, in one sentence that holds for the next session too, without a path or an address. Where a rule that follow-ups next shows fits, give it word for word"
        )]
        rule: Option<Rule>,
    },
    #[command(
        about = "Rank the rules behind the corrections by how many sessions needed each",
        after_help = "Several corrections in one session count as one session. It prints no message, only rules and counts, with how many follow-ups are still unlabelled."
    )]
    Rules,
    #[command(
        about = "Merge two spellings of one rule: every correction with the first gets the second",
        after_help = "Both must be given word for word as follow-ups rules prints them. An agent cannot merge away a rule that a person gave."
    )]
    Merge {
        #[arg(value_name = "RULE", help = "The spelling that goes")]
        from: Rule,
        #[arg(value_name = "INTO", help = "The spelling that stays")]
        into: Rule,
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
        FollowUps::Next { count, to_check } => {
            let wanted = if to_check {
                Wanted::LabelledByAnAgent
            } else {
                Wanted::Unlabelled
            };
            let next = Next::read(hand.state_dir(), wanted, count)?;
            hand.show(&next.human(), &serde_json::to_value(&next)?)
        }
        FollowUps::Label { id, kind, rule } => {
            let kind = kind.with(rule)?;
            let label = label(hand.state_dir(), &id, kind, By::of_this_command())?;
            hand.show(
                &format!(
                    "{} labelled {} as {}",
                    label.by.in_words(),
                    label.id,
                    label.kind.in_words()
                ),
                &serde_json::to_value(&label)?,
            )
        }
        FollowUps::Rules => {
            let rules = Rules::read(hand.state_dir())?;
            hand.show(&rules.human(), &serde_json::to_value(&rules)?)
        }
        FollowUps::Merge { from, into } => {
            let merged = merge(hand.state_dir(), &from, &into, By::of_this_command())?;
            hand.show(
                &format!("{merged} corrections now have the rule: {into}"),
                &json!({"rule": into, "merged": merged}),
            )
        }
    }
}
