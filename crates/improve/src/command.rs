use std::path::PathBuf;

use anyhow::{Context, ensure};
use clap::{Arg, ArgMatches, Command, value_parser};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use machines::improvement::Event;
use mining::{AssignmentFiles, Past, Pattern};
use serde_json::json;
use wf::{Factory, Hand};

use crate::answers::{Answer, Answers, FILE};
use crate::cost_before::{CostBefore, LOOKS_BACK};
use crate::covered::{GithubIssues, Here, offered_in};
use crate::next::next;
use crate::reason::holds_words_of_a_session;

pub const DRAFTS: &str = "improvement-drafts";
const MIN_SESSIONS: usize = 5;
const LOOKS_BACK_DAYS: i64 = LOOKS_BACK.as_hours() / 24;

struct Asked {
    past: Past,
    root: PathBuf,
    today: Date,
    files: AssignmentFiles,
}

pub fn register(factory: Factory) -> Factory {
    register_with_assignment_in(factory, &[])
}

pub fn register_with_assignment_in(factory: Factory, files: &[&str]) -> Factory {
    factory.command(command(files), run)
}

fn command(assignment_files: &[&str]) -> Command {
    let id = || {
        Arg::new("id")
            .value_name("ID")
            .required(true)
            .help("The suggestion, as improve next names it")
    };
    Command::new("improve")
        .about("One next improvement to the harness at a time, from what past sessions lost most on")
        .after_help(format!(
            "Your answers are kept in {FILE} at the top of the checkout. Commit it, so that a no holds for everyone. Nothing is filed, committed or switched on by itself."
        ))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(mining::assignment_files_arg(assignment_files))
        .subcommand(
            Command::new("next")
                .about("Show the pattern that cost sessions the most, and a draft of its fix")
                .after_help(format!(
                    "Reads the last {LOOKS_BACK_DAYS} days. The cost is the time sessions waited for the calls, and {:#} for each call to make it and read its answer. A wait counts only where nothing but everyday commands ran in the same call. A pattern that a guard, check, job, guide, open unit or open issue covers already is passed over. Changes nothing.",
                    mining::EACH_CALL
                )),
        )
        .subcommand(
            Command::new("accept")
                .about("Write the draft into the checkout, for you to finish and commit")
                .arg(id())
                .arg(
                    Arg::new("to")
                        .long("to")
                        .value_name("DIR")
                        .value_parser(value_parser!(PathBuf))
                        .help(format!(
                            "The directory the draft goes to, instead of {DRAFTS} at the top of the checkout"
                        )),
                ),
        )
        .subcommand(
            Command::new("decline")
                .about("Say no. It is not suggested again until its cost has doubled")
                .arg(id())
                .arg(
                    Arg::new("why")
                        .long("why")
                        .value_name("REASON")
                        .required(true)
                        .value_parser(one_line_reason)
                        .help("Why not, in one line and without a command, path or name from a session, since it is kept in a tracked file"),
                ),
        )
        .subcommand(
            Command::new("later")
                .about("Put it off until a day")
                .arg(id())
                .arg(
                    Arg::new("until")
                        .long("until")
                        .value_name("DATE")
                        .required(true)
                        .value_parser(value_parser!(Date))
                        .help("The first day it may be suggested again, such as 2027-01-15, in UTC"),
                ),
        )
}

fn one_line_reason(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_control) {
        return Err(String::from("give the reason in one line of words"));
    }
    Ok(text.to_owned())
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let (name, asked) = matches
        .subcommand()
        .context("improve needs a subcommand: improve --help lists them")?;
    let now = hand.now();
    let files = mining::assignment_files(matches);
    let here = Asked {
        root: hand.root()?.to_path_buf(),
        past: Past::since(now.checked_sub(LOOKS_BACK)?, files.clone(), hand)?,
        today: TimeZone::UTC.to_datetime(now).date(),
        files,
    };
    match name {
        "next" => show_next(&here, hand),
        "accept" => accept(asked, &here, hand),
        "decline" => decline(asked, &here, hand),
        "later" => later(asked, &here, hand),
        other => anyhow::bail!("improve has no subcommand {other}: improve --help lists them"),
    }
}

fn show_next(asked: &Asked, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let answers = Answers::read(&asked.root)?;
    let units = hand.tracker().list(None)?;
    let issues = GithubIssues::of(hand.gh(), &asked.root);
    let here = Here {
        guards: hand.guards(),
        offered: offered_in(hand),
        guides: guides::in_checkout(&asked.root)?.guides,
        root: asked.root.clone(),
        units,
        issues: &issues,
    };
    let found = next(
        &asked.past,
        &here,
        &answers,
        MIN_SESSIONS,
        asked.today,
        &asked.before(hand),
    )?;
    hand.show(
        &found.in_words(LOOKS_BACK_DAYS, MIN_SESSIONS),
        &found.json(),
    )
}

fn accept(matches: &ArgMatches, asked: &Asked, hand: &Hand<'_>) -> anyhow::Result<()> {
    let id = asked_id(matches)?;
    let mut answers = Answers::read(&asked.root)?;
    let pattern = asked.pattern(id)?.with_context(|| not_seen(id))?;
    let answer = Answer {
        answer: Event::Accept,
        on: asked.today,
        why: None,
        until: None,
        cost: pattern.cost,
    };
    let before = asked.before(hand);
    answers.may_take(id, &answer, &before)?;
    let folder = matches
        .get_one::<PathBuf>("to")
        .cloned()
        .unwrap_or_else(|| asked.root.join(DRAFTS));
    let fix = asked.past.fix(&pattern.name, MIN_SESSIONS)?;
    let written = fix.write_to(&folder)?;
    answers.take(id, answer, &asked.root, &before)?;
    hand.show(
        &format!(
            "The draft of the {} is in {}, and what it rests on in {}.\nNothing uses it yet: finish what it leaves open, move it to where it belongs, and commit it with {FILE}.",
            fix.remedy(),
            written.piece.display(),
            written.evidence.display()
        ),
        &json!({"id": id, "answer": "accept", "draft": written.piece, "evidence": written.evidence}),
    )
}

fn decline(matches: &ArgMatches, asked: &Asked, hand: &Hand<'_>) -> anyhow::Result<()> {
    let id = asked_id(matches)?;
    let why: &String = matches.get_one("why").context("decline needs --why")?;
    let mut answers = Answers::read(&asked.root)?;
    let pattern = asked.pattern(id)?;
    let of_sessions = pattern
        .as_ref()
        .map(|pattern| pattern.phrases_of_sessions(&asked.past.calls))
        .unwrap_or_default();
    let secrets = lane::secrets_near([asked.root.as_path()]);
    if let Some(held) = holds_words_of_a_session(why, &of_sessions, &secrets) {
        anyhow::bail!(
            "the reason holds {held}, and {FILE} is tracked, so everyone who reads the repository would see it: say why in other words"
        );
    }
    let cost = pattern
        .map(|pattern| pattern.cost)
        .or_else(|| answers.last_cost(id))
        .with_context(|| not_seen(id))?;
    let answer = Answer {
        answer: Event::Decline,
        on: asked.today,
        why: Some(why.clone()),
        until: None,
        cost,
    };
    answers.take(id, answer, &asked.root, &asked.before(hand))?;
    hand.show(
        &format!(
            "Declined. It is not suggested again until it costs twice as much. Commit {FILE}, so that this holds for everyone."
        ),
        &json!({"id": id, "answer": "decline"}),
    )
}

fn later(matches: &ArgMatches, asked: &Asked, hand: &Hand<'_>) -> anyhow::Result<()> {
    let id = asked_id(matches)?;
    let until: Date = *matches.get_one("until").context("later needs --until")?;
    ensure!(
        until > asked.today,
        "--until {until} is not after today, {}: give a later day",
        asked.today
    );
    let mut answers = Answers::read(&asked.root)?;
    let cost = asked
        .pattern(id)?
        .map(|pattern| pattern.cost)
        .or_else(|| answers.last_cost(id))
        .with_context(|| not_seen(id))?;
    let answer = Answer {
        answer: Event::PutOff,
        on: asked.today,
        why: None,
        until: Some(until),
        cost,
    };
    answers.take(id, answer, &asked.root, &asked.before(hand))?;
    hand.show(
        &format!("Put off until {until}. Commit {FILE}, so that this holds for everyone."),
        &json!({"id": id, "answer": "later", "until": until}),
    )
}

impl Asked {
    fn before<'a>(&'a self, hand: &'a Hand<'_>) -> CostBefore<'a> {
        CostBefore::new(|since| Past::since(since, self.files.clone(), hand))
    }

    fn pattern(&self, id: &str) -> anyhow::Result<Option<Pattern<'_>>> {
        Ok(self
            .past
            .costliest_first()?
            .into_iter()
            .find(|pattern| pattern.id() == id))
    }
}

fn asked_id(matches: &ArgMatches) -> anyhow::Result<&String> {
    matches
        .get_one("id")
        .context("give the ID that improve next shows")
}

fn not_seen(id: &str) -> String {
    format!(
        "nothing named {id} recurred in the last {LOOKS_BACK_DAYS} days: improve next shows the ID to answer"
    )
}
