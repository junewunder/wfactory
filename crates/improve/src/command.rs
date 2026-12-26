use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use clap::{Arg, ArgMatches, Command, value_parser};
use facts::Keeping;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use machines::improvement::{Event, State};
use mining::{AssignmentFiles, Cost, Past, Pattern};
use serde_json::{Value, json};
use wf::{Factory, Hand};

use crate::answers::{Answer, Answers, FILE, Placed};
use crate::cost_before::{CostBefore, LOOKS_BACK};
use crate::covered::{GithubIssues, Here, offered_in};
use crate::listed::{as_json, line};
use crate::look::{CANNOT_TELL_STANDS_AT, ENOUGH, Look, Looking};
use crate::next::next;
use crate::reason::holds_words_of_a_session;
use crate::taken_out::{ToTakeOut, how};
use crate::words::times;

pub const DRAFTS: &str = "improvement-drafts";
const MIN_SESSIONS: usize = 5;
const SHORTEST_COMMIT: usize = 7;
const LOOKS_BACK_DAYS: i64 = LOOKS_BACK.as_hours() / 24;

struct Asked {
    past: Past,
    root: PathBuf,
    today: Date,
    files: AssignmentFiles,
}

pub trait InRepository: Keeping {
    const ASSIGNMENT_FILES: &'static [&'static str] = &[];

    fn how_to_retire(out: &ToTakeOut<'_>) -> String {
        out.in_guides_or_the_files()
    }
}

pub fn register<R: InRepository>(factory: Factory) -> Factory {
    factory.command(command(R::ASSIGNMENT_FILES), run::<R>)
}

fn command(assignment_files: &[&str]) -> Command {
    let id = || {
        Arg::new("id")
            .value_name("ID")
            .required(true)
            .help("The suggestion, as improve next names it")
    };
    let why = |help: &'static str| {
        Arg::new("why")
            .long("why")
            .value_name("REASON")
            .required(true)
            .value_parser(one_line_reason)
            .help(help)
    };
    Command::new("improve")
        .about("One next improvement to the harness at a time, from what past sessions lost most on")
        .after_help(format!(
            "Your answers are kept in {FILE} at the top of the checkout. Commit it, so that a no holds for everyone. The verdicts on what was accepted are kept there too. Nothing is filed, committed, switched on or removed by itself."
        ))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(mining::assignment_files_arg(assignment_files))
        .subcommand(
            Command::new("next")
                .about("Show the pattern that cost sessions the most, and a draft of its fix")
                .after_help(format!(
                    "Reads the last {LOOKS_BACK_DAYS} days. The cost is the time sessions waited for the calls, and {:#} for each call to make it and read its answer. A wait counts only where nothing but everyday commands ran in the same call. A pattern that a guard, check, job, guide, open unit or open issue covers already is passed over. An accepted piece that improve list found to have no clear effect, or to have made things worse, comes first, to be taken out or kept. Changes nothing.",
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
                .arg(why("Why not, in one line and without a command, path or name from a session, since it is kept in a tracked file")),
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
        .subcommand(
            Command::new("list")
                .about("Show each accepted piece as too early, worked, no clear effect or made things worse")
                .after_help(format!(
                    "The pattern is counted in the sessions that ran without the piece, from {LOOKS_BACK_DAYS} days before it was accepted, and in those that ran with it, as facts before-after does. A pattern found in review findings, failed checks, empty inputs or check runs is counted in units.\n\nA verdict is taken once, when {ENOUGH} sessions have run with the piece, and written to {FILE}. If no clear difference shows by then, or it cannot be told, more sessions are waited for, and after {CANNOT_TELL_STANDS_AT} \"no clear effect\" stands, with the reason. A pattern that had stopped before the piece was there gives \"no clear effect\" too. Later sessions count only when improve look asks again. For a piece that went into a file that was there before, no verdict is taken until improve look was told the commit that brought it.\n\nWhat a piece costs is its words, and how often sessions were given them. The time a check takes to run is not in it."
                )),
        )
        .subcommand(
            Command::new("look")
                .about("Take the verdict on an accepted piece again, with the sessions since")
                .arg(id())
                .arg(
                    Arg::new("piece")
                        .long("piece")
                        .value_name("PATH")
                        .help("The file on the default branch the piece went to, as facts harness names it. Needed when the file is not named like the draft, and kept"),
                )
                .arg(
                    Arg::new("commit")
                        .long("commit")
                        .value_name("COMMIT")
                        .requires("piece")
                        .value_parser(commit_id)
                        .help("The commit on the default branch that brought the piece, which for a pull request is its merge commit. Needed when the file was there before, and kept"),
                ),
        )
        .subcommand(
            Command::new("keep")
                .about("Keep a piece that improve next would take out. It is not asked again by itself")
                .arg(id())
                .arg(why("Why it stays, in one line and without a command, path or name from a session, since it is kept in a tracked file")),
        )
        .subcommand(
            Command::new("take-out")
                .about("Say that a piece goes, and show how to take it out. Removes nothing itself")
                .arg(id()),
        )
}

fn one_line_reason(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_control) {
        return Err(String::from("give the reason in one line of words"));
    }
    Ok(text.to_owned())
}

fn commit_id(text: &str) -> Result<String, String> {
    let is_one = text.len() >= SHORTEST_COMMIT && text.bytes().all(|it| it.is_ascii_hexdigit());
    is_one.then(|| text.to_ascii_lowercase()).ok_or_else(|| {
        format!("give the commit by its id, at least {SHORTEST_COMMIT} digits of it")
    })
}

fn run<R: InRepository>(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let (name, asked) = matches
        .subcommand()
        .context("improve needs a subcommand: improve --help lists them")?;
    let now = hand.now();
    let files = mining::assignment_files(matches);
    let root = hand.root()?.to_path_buf();
    let today = TimeZone::UTC.to_datetime(now).date();
    match name {
        "list" => return list::<R>(&root, today, files, hand),
        "look" => return look::<R>(asked, &root, today, files, hand),
        "take-out" => return take_out::<R>(asked, &root, today, hand),
        _ => {}
    }
    let here = Asked {
        past: Past::since(now.checked_sub(LOOKS_BACK)?, files.clone(), hand)?,
        root,
        today,
        files,
    };
    match name {
        "next" => show_next(&here, hand),
        "accept" => accept(asked, &here, hand),
        "decline" => decline(asked, &here, hand),
        "later" => later(asked, &here, hand),
        "keep" => keep(asked, &here, hand),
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
    let mut answer = Answer::of(Event::Accept, asked.today, pattern.cost);
    let before = asked.before(hand);
    answers.may_take(id, &answer, &before)?;
    let folder = matches
        .get_one::<PathBuf>("to")
        .cloned()
        .unwrap_or_else(|| asked.root.join(DRAFTS));
    let fix = asked.past.fix(&pattern.name, MIN_SESSIONS)?;
    let written = fix.write_to(&folder)?;
    answer.drafted = Some(fix.in_sessions());
    answers.take(id, answer, &asked.root, &before)?;
    hand.show(
        &format!(
            "The draft of the {} is in {}, and what it rests on in {}.\nNothing uses it yet: finish what it leaves open, move it to where it belongs, and commit it with {FILE}. Under the draft's name improve list finds it by itself. If it goes into a file that is there already, say so once it landed: improve look {id} --piece PATH --commit COMMIT",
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
    asked.refuse_words_of_a_session(id, why)?;
    let mut answers = Answers::read(&asked.root)?;
    let answer = Answer {
        why: Some(why.clone()),
        ..Answer::of(Event::Decline, asked.today, asked.cost_of(id, &answers)?)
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
    let answer = Answer {
        until: Some(until),
        ..Answer::of(Event::PutOff, asked.today, asked.cost_of(id, &answers)?)
    };
    answers.take(id, answer, &asked.root, &asked.before(hand))?;
    hand.show(
        &format!("Put off until {until}. Commit {FILE}, so that this holds for everyone."),
        &json!({"id": id, "answer": "later", "until": until}),
    )
}

fn keep(matches: &ArgMatches, asked: &Asked, hand: &Hand<'_>) -> anyhow::Result<()> {
    let id = asked_id(matches)?;
    let why: &String = matches.get_one("why").context("keep needs --why")?;
    asked.refuse_words_of_a_session(id, why)?;
    let mut answers = Answers::read(&asked.root)?;
    let answer = Answer {
        why: Some(why.clone()),
        ..answers.about_the_accepted(id, Event::Keep, asked.today)?
    };
    answers.take(id, answer, &asked.root, &asked.before(hand))?;
    hand.show(
        &format!(
            "It stays, and is not asked about again unless improve look takes a new verdict. Commit {FILE}."
        ),
        &json!({"id": id, "answer": "keep"}),
    )
}

fn list<K: Keeping>(
    root: &Path,
    today: Date,
    files: AssignmentFiles,
    hand: &Hand<'_>,
) -> anyhow::Result<()> {
    let mut answers = Answers::read(root)?;
    let waiting: Vec<String> = answers
        .accepted()?
        .iter()
        .filter(|accepted| accepted.state == State::Accepted)
        .map(|accepted| accepted.id.to_owned())
        .collect();
    let mut too_early = BTreeMap::new();
    let mut told = 0;
    if !waiting.is_empty() {
        let looking = Looking::of::<K>(hand, files)?;
        for id in waiting {
            let accepted = answers.accepted_as(&id)?;
            match looking.at(&accepted, accepted.placed(), hand)? {
                Look::TooEarly(why) => {
                    too_early.insert(id, why);
                }
                Look::Told(verdict, looked) => {
                    answers.keep_verdict(&id, (verdict, looked), today, root)?;
                    told += 1;
                }
            }
        }
    }
    let accepted = answers.accepted()?;
    let why = |id: &str| too_early.get(id).map(String::as_str);
    let mut lines: Vec<String> = accepted
        .iter()
        .map(|accepted| line(accepted, why(accepted.id)))
        .collect();
    if lines.is_empty() {
        lines.push(String::from(
            "Nothing was accepted here yet: improve next suggests something.",
        ));
    }
    if told > 0 {
        lines.push(format!(
            "{} new. Commit {FILE} to keep it for everyone.",
            times(told, "verdict")
        ));
    }
    let every: Vec<Value> = accepted
        .iter()
        .map(|accepted| as_json(accepted, why(accepted.id)))
        .collect();
    hand.show(
        &lines.join("\n\n"),
        &json!({"accepted": every, "new_verdicts": told}),
    )
}

fn look<K: Keeping>(
    matches: &ArgMatches,
    root: &Path,
    today: Date,
    files: AssignmentFiles,
    hand: &Hand<'_>,
) -> anyhow::Result<()> {
    let id = asked_id(matches)?;
    let mut answers = Answers::read(root)?;
    let accepted = answers.accepted_as(id)?;
    let as_before = accepted.placed();
    let commit = matches.get_one::<String>("commit").map(String::as_str);
    let asked = matches.get_one::<String>("piece").map(|piece| Placed {
        piece,
        commit: commit.or_else(|| as_before.filter(|before| before.piece == piece)?.commit),
    });
    let looking = Looking::of::<K>(hand, files)?;
    if let Some(asked) = asked {
        looking.is_there(&accepted, asked, hand)?;
    }
    let is_moved = asked.is_some() && asked != as_before;
    let placing = Answer {
        piece: asked.map(|asked| asked.piece.to_owned()),
        commit: asked.and_then(|asked| Some(asked.commit?.to_owned())),
        ..answers.about_the_accepted(id, Event::Place, today)?
    };
    answers.may_take(id, &placing, &CostBefore::never_read())?;
    let found = looking.at(&accepted, asked.or(as_before), hand)?;
    if is_moved {
        answers.take(id, placing, root, &CostBefore::never_read())?;
    }
    let too_early = match found {
        Look::TooEarly(why) => Some(why),
        Look::Told(verdict, looked) => {
            answers.keep_verdict(id, (verdict, looked), today, root)?;
            None
        }
    };
    let accepted = answers.accepted_as(id)?;
    hand.show(
        &line(&accepted, too_early.as_deref()),
        &as_json(&accepted, too_early.as_deref()),
    )
}

fn take_out<R: InRepository>(
    matches: &ArgMatches,
    root: &Path,
    today: Date,
    hand: &Hand<'_>,
) -> anyhow::Result<()> {
    let id = asked_id(matches)?;
    let mut answers = Answers::read(root)?;
    let accepted = answers.accepted_as(id)?;
    let how = accepted
        .looked()
        .map(|(_, looked)| (looked.piece.clone(), how(looked, R::how_to_retire)))
        .with_context(|| {
            format!("{id} has no verdict yet, so nothing shows whether it helped: improve list gives one, and improve decline {id} drops it without")
        })?;
    let answer = answers.about_the_accepted(id, Event::TakeOut, today)?;
    answers.take(id, answer, root, &CostBefore::never_read())?;
    let (piece, how) = how;
    hand.show(
        &format!("Nothing was removed. To take {piece} out:\n{how}\nCommit that with {FILE}."),
        &json!({"id": id, "answer": "take_out", "piece": piece, "how": how}),
    )
}

impl Asked {
    fn before<'a>(&'a self, hand: &'a Hand<'_>) -> CostBefore<'a> {
        CostBefore::new(|since| Past::since(since, self.files.clone(), hand))
    }

    fn cost_of(&self, id: &str, answers: &Answers) -> anyhow::Result<Cost> {
        self.pattern(id)?
            .map(|pattern| pattern.cost)
            .or_else(|| answers.last_cost(id))
            .with_context(|| not_seen(id))
    }

    fn refuse_words_of_a_session(&self, id: &str, why: &str) -> anyhow::Result<()> {
        let of_sessions = self
            .pattern(id)?
            .map(|pattern| pattern.phrases_of_sessions(&self.past.calls))
            .unwrap_or_default();
        let secrets = lane::secrets_near([self.root.as_path()]);
        if let Some(held) = holds_words_of_a_session(why, &of_sessions, &secrets) {
            anyhow::bail!(
                "the reason holds {held}, and {FILE} is tracked, so everyone who reads the repository would see it: say why in other words"
            );
        }
        Ok(())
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
