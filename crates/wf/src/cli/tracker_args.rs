use std::num::NonZeroU32;
use std::path::PathBuf;

use jiff::SignedDuration;
use tracker::{LabelChange, QuestionRef};

use super::parsers::{parse_duration, parse_json, parse_label};
use crate::unit_name::{Needed, SPELLINGS, UnitName, VALUE_NAME};

const UNIT: &str = "The unit: its id, its key, OWNER/REPO#N or issue:N";

#[derive(Debug, clap::Args)]
pub struct AddArgs {
    #[arg(
        required_unless_present_any = ["like", "file"],
        help = "A short title for the unit; with --like, the earlier unit's if left out"
    )]
    pub title: Option<String>,
    #[arg(
        long,
        value_name = "PLAN",
        conflicts_with_all = ["title", "like", "body", "kind", "needs", "from", "payload", "key", "labels", "priority", "pictures"],
        help = "Add every unit in this JSON Lines file and the needs between them, or none of them if a line is refused"
    )]
    pub file: Option<PathBuf>,
    #[arg(
        long,
        requires = "file",
        conflicts_with_all = ["title", "like"],
        help = "Check the plan and print it in the order it could be worked, and add nothing"
    )]
    pub dry_run: bool,
    #[arg(
        long,
        value_name = VALUE_NAME,
        help = "Make the unit like this earlier one, whatever its state, with only the differences given; a unit made from a GitHub issue is refused"
    )]
    pub like: Option<UnitName>,
    #[arg(long, help = "What the unit asks for, in full")]
    pub body: Option<String>,
    #[arg(
        long,
        help = "Which program works the unit, such as unit or review; a factory refuses a kind it has no program for. If neither this nor --like is given, it is unit, or the factory's only kind if it does not work unit; a factory with several kinds and no unit refuses and lists them"
    )]
    pub kind: Option<String>,
    #[arg(
        long = "needs",
        value_name = "UNIT|q:QUESTION|probe:NAME:ARG|after:TIME",
        help = "A unit (its id, its key, OWNER/REPO#N or issue:N) that must be done, a question (q:<name> or q:<id>) that must be answered or withdrawn, a probe the factory registers (probe:<name>:<argument>) that must say met, or a time (after:2026-12-10T02:00:00Z) that must pass, before this unit can be claimed; repeat for more"
    )]
    pub needs: Vec<Needed>,
    #[arg(
        long,
        value_name = "REV",
        help = "Start the unit's first work tree at this commit of the factory's checkout, such as a branch an older harness left, instead of the remote branch's tip"
    )]
    pub from: Option<String>,
    #[arg(
        long,
        value_name = "JSON",
        value_parser = parse_json,
        help = "Data the unit's program reads, as one JSON value such as '{\"function\":\"clamp\"}'; fixed once added"
    )]
    pub payload: Option<serde_json::Value>,
    #[arg(
        long,
        help = "What the unit is about in the project's words, such as mage/fireball: added only when no unit with this key is still open, otherwise that unit is shown"
    )]
    pub key: Option<String>,
    #[arg(
        long = "label",
        value_name = "LABEL",
        value_parser = parse_label,
        help = "A label for lanes to choose by with --only and --not; repeat for more"
    )]
    pub labels: Vec<String>,
    #[arg(
        long = "picture",
        value_name = "FILE",
        help = "A PNG, JPEG, GIF or WebP picture the unit's session should look at: copied into the state directory and linked at the end of the body under its file name, for a program that gathers the unit's pictures; repeat for more"
    )]
    pub pictures: Vec<PathBuf>,
    #[arg(
        long,
        allow_negative_numbers = true,
        help = "Claimed before every unit of lower priority, oldest first among equals; 0 if neither this nor --like is given"
    )]
    pub priority: Option<i64>,
}

#[derive(Debug, clap::Args)]
pub struct LabelArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(
        required = true,
        allow_hyphen_values = true,
        value_name = "+LABEL|-LABEL",
        help = "+name adds a label, -name removes one"
    )]
    pub changes: Vec<LabelChange>,
}

#[derive(Debug, clap::Args)]
pub struct PrioritizeArgs {
    #[arg(
        value_name = VALUE_NAME,
        help = "The unit by its id or key, or the issue, which needs no unit yet, as OWNER/REPO#N or issue:N"
    )]
    pub id: UnitName,
    #[arg(
        allow_negative_numbers = true,
        required_unless_present = "first",
        help = "The new priority"
    )]
    pub priority: Option<i64>,
    #[arg(
        long,
        conflicts_with = "priority",
        help = "Put it above everything that now waits, in place of a priority"
    )]
    pub first: bool,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why it moves in the queue"
    )]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct ExemptArgs {
    #[arg(
        value_name = VALUE_NAME,
        help = "The unit by its id or key, or the issue, which needs no unit yet, as OWNER/REPO#N or issue:N"
    )]
    pub which: UnitName,
    #[arg(long, alias = "why", help = "Why it cannot wait for the hold to lift")]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct UnexemptArgs {
    #[arg(
        value_name = VALUE_NAME,
        help = "The unit by its id or key, or the issue as OWNER/REPO#N or issue:N"
    )]
    pub which: UnitName,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why it can wait after all"
    )]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct NeedArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(
        value_name = "UNIT|q:QUESTION|probe:NAME:ARG|after:TIME",
        help = "The unit it needs done (its id, its key, OWNER/REPO#N or issue:N), q:<name> or q:<id> it needs resolved, probe:<name>:<argument> it needs met, or after:<time> it needs passed"
    )]
    pub on: Needed,
}

#[derive(Debug, clap::Args)]
pub struct UnneedArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(
        value_name = "UNIT|q:QUESTION|probe:NAME:ARG|after:TIME",
        help = "The unit (its id, its key, OWNER/REPO#N or issue:N), q:<name> or q:<id>, probe:<name>:<argument> or after:<time> it no longer needs"
    )]
    pub on: Needed,
}

#[derive(Debug, clap::Args)]
pub struct AnswerArgs {
    #[arg(
        value_name = "QUESTION",
        help = "The question: its name or id, with or without q:"
    )]
    pub question: QuestionRef,
    #[arg(help = "The key of the option chosen, when the question offers options")]
    pub key: Option<String>,
    #[arg(long, alias = "why", help = "Why this answer")]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct WithdrawArgs {
    #[arg(
        value_name = "QUESTION",
        help = "The question: its name or id, with or without q:"
    )]
    pub question: QuestionRef,
    #[arg(long, alias = "why", help = "Why it is withdrawn")]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct ShowArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
}

#[derive(Debug, clap::Args)]
pub struct StepsArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(
        long,
        conflicts_with = "all",
        help = "The steps of this attempt, counted from 1, in place of the last"
    )]
    pub attempt: Option<u32>,
    #[arg(long, help = "The steps of every attempt")]
    pub all: bool,
}

#[derive(Debug, clap::Args)]
pub struct WhenArgs {
    #[arg(
        value_name = VALUE_NAME,
        required_unless_present = "all",
        conflicts_with = "all",
        help = format!("The units, each by {SPELLINGS}; with more than one, also when all of them are done")
    )]
    pub ids: Vec<UnitName>,
    #[arg(long, help = "Every queued unit, in the order lanes claim")]
    pub all: bool,
}

#[derive(Debug, clap::Args)]
pub struct WaitArgs {
    #[arg(
        required = true,
        value_name = VALUE_NAME,
        help = format!("The units, each by {SPELLINGS}")
    )]
    pub ids: Vec<UnitName>,
    #[arg(
        long,
        help = "Wait until every one of the units is there, not only the first"
    )]
    pub all: bool,
    #[arg(
        long = "for",
        value_name = "DURATION",
        value_parser = parse_duration,
        help = "Give up after this long, such as 90s, 30m or 2h; waits for good when left out"
    )]
    pub length: Option<SignedDuration>,
}

#[derive(Debug, clap::Args)]
pub struct ClaimArgs {
    #[arg(
        long,
        help = "Who is claiming: the name later commands log as the actor"
    )]
    pub holder: String,
    #[arg(long, default_value = "30m", value_parser = parse_duration, help = "How long the claim holds without a renew, such as 90s, 30m or 2h")]
    pub ttl: SignedDuration,
}

#[derive(Debug, clap::Args)]
pub struct RenewArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(long, help = "The attempt number your claim returned")]
    pub attempt: u32,
    #[arg(long, default_value = "30m", value_parser = parse_duration, help = "The new lease, counted from now, such as 90s, 30m or 2h")]
    pub ttl: SignedDuration,
}

#[derive(Debug, clap::Args)]
pub struct FinishArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(long, help = "The attempt number your claim returned")]
    pub attempt: u32,
    #[arg(long, default_value = "", help = "What was done")]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct ReleaseArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(long, help = "The attempt number your claim returned")]
    pub attempt: u32,
    #[arg(long, help = "Why the unit goes back")]
    pub reason: String,
}

#[derive(Debug, clap::Args)]
pub struct EscalateArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(long, help = "The attempt number your claim returned")]
    pub attempt: u32,
    #[arg(long, help = "What the owner needs to decide")]
    pub reason: String,
}

#[derive(Debug, clap::Args)]
pub struct RequeueArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(
        long,
        value_name = "N",
        help = "Give the unit this many attempts from now on, in place of what it had left. It may be more than the factory's limit. Without it the attempts already made still count, and a unit that used them up gets one more"
    )]
    pub attempts: Option<NonZeroU32>,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why it goes back and what to do differently: Cx::previous_attempt gives it to the next attempt's program"
    )]
    pub note: String,
    #[arg(
        long,
        value_name = "DURATION",
        value_parser = parse_duration,
        help = "When a lane works the unit, wait this long at most, such as 2m, for its attempt to end, and say how it did. Past it the command fails and the call stands"
    )]
    pub wait: Option<SignedDuration>,
}

#[derive(Debug, clap::Args)]
pub struct NoteArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(
        value_parser = clap::builder::NonEmptyStringValueParser::new(),
        help = "What was tried, such as \"restarted the proxy\""
    )]
    pub text: String,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why you recorded what was tried"
    )]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct EditArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(
        long,
        required_unless_present_any = ["body", "body_file", "payload"],
        help = "The new title; left as it is without this"
    )]
    pub title: Option<String>,
    #[arg(
        long,
        help = "The new body, in full; left as it is without this or --body-file"
    )]
    pub body: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with = "body",
        help = "Read the new body, in full, from this file"
    )]
    pub body_file: Option<PathBuf>,
    #[arg(
        long,
        value_name = "JSON",
        hide = true,
        allow_hyphen_values = true,
        help = "Refused: a payload is fixed once its unit is added"
    )]
    pub payload: Option<String>,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why it is edited: Cx::previous_attempt gives it to the next attempt's program"
    )]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct TellArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(
        value_parser = clap::builder::NonEmptyStringValueParser::new(),
        help = "What the session should know, such as \"the fault is in the parser, leave the printer alone\"; at most 8 KiB"
    )]
    pub text: String,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why you tell it, for the record: the session does not see this"
    )]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct ParkArgs {
    #[arg(
        value_name = VALUE_NAME,
        help = "The unit by its id or key, or the issue, which needs no unit yet, as OWNER/REPO#N or issue:N"
    )]
    pub id: UnitName,
    #[arg(
        long = "for",
        value_name = "LENGTH",
        conflicts_with = "wait",
        value_parser = parse_duration,
        help = "Only for an issue with no unit: how long it stays parked, such as 12h, before lanes may take it again by themselves; without it, until tracker unpark"
    )]
    pub length: Option<SignedDuration>,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why it waits: Cx::previous_attempt gives it to the next attempt's program"
    )]
    pub note: String,
    #[arg(
        long,
        value_name = "DURATION",
        value_parser = parse_duration,
        help = "When a lane works the unit, wait this long at most, such as 2m, for its attempt to end, and say how it did. Past it the command fails and the call stands"
    )]
    pub wait: Option<SignedDuration>,
}

#[derive(Debug, clap::Args)]
pub struct RecallArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why it is recalled: Cx::previous_attempt gives it to the next attempt's program"
    )]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct UnparkArgs {
    #[arg(
        value_name = VALUE_NAME,
        help = "The unit by its id or key, or the parked issue as OWNER/REPO#N or issue:N"
    )]
    pub id: UnitName,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why it goes back and what to do differently: Cx::previous_attempt gives it to the next attempt's program"
    )]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct UndoArgs {
    #[arg(value_name = VALUE_NAME, help = format!("The landed unit: {SPELLINGS}"))]
    pub id: UnitName,
    #[arg(
        long,
        alias = "why",
        value_parser = clap::builder::NonEmptyStringValueParser::new(),
        help = "Why it is taken out: the new unit's session reads it"
    )]
    pub note: String,
}

#[derive(Debug, clap::Args)]
pub struct DoneArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "How it landed, or why it counts as done: tracker show and the units that need it have it"
    )]
    pub note: String,
    #[arg(
        long,
        help = "Mark it done also when wf finds no proof that it landed. No commit is recorded then, and tracker show says on whose word it is done"
    )]
    pub on_my_word: bool,
}

#[derive(Debug, clap::Args)]
pub struct DropArgs {
    #[arg(value_name = VALUE_NAME, help = UNIT)]
    pub id: UnitName,
    #[arg(long, alias = "why", default_value = "", help = "Why it is dropped")]
    pub note: String,
    #[arg(
        long,
        value_name = "DURATION",
        value_parser = parse_duration,
        help = "When a lane works the unit, wait this long at most, such as 2m, for its attempt to end, and say how it did. Past it the command fails and the call stands"
    )]
    pub wait: Option<SignedDuration>,
}
