use std::path::PathBuf;

use clap::Args;

use super::parsers::{parse_json, parse_label};
use crate::unit_name::{Needed, UnitName, VALUE_NAME};

#[derive(Debug, Args)]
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
