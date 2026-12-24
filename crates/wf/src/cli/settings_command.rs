use clap::{Args, Subcommand};
use tracker::{Effort, OwnerAction};

use super::OwnerAct;
use crate::unit_name::{UnitName, VALUE_NAME};

#[derive(Debug, Args)]
pub struct SettingsOf {
    #[arg(
        long,
        value_name = "KIND",
        help = "For every unit of this kind, in this run and later ones, instead of the open run"
    )]
    pub kind: Option<String>,
    #[arg(long, value_name = VALUE_NAME, conflicts_with = "kind", help = "For this unit alone, until it is done or dropped, instead of the open run: its id, its key, OWNER/REPO#N or issue:N")]
    pub unit: Option<UnitName>,
}

#[derive(Debug, Subcommand)]
pub enum SettingsCommand {
    #[command(
        about = "Set the model, the effort or both for the open run, a kind of unit or one unit",
        after_help = "Without --kind or --unit it is for the open run, and ends with it. Setting a value again replaces it.\n\nA factory can pin a worker's model, and then the model changes by a pull request and is refused here; its effort can still be set."
    )]
    Set {
        #[command(flatten)]
        of: SettingsOf,
        #[arg(
            long,
            value_name = "MODEL",
            required_unless_present = "effort",
            help = "The model, as the worker's program takes it; in a factory with more than one worker it needs --worker"
        )]
        model: Option<String>,
        #[arg(
            long,
            value_name = "EFFORT",
            help = "How hard the model thinks: low, medium, high, xhigh or max"
        )]
        effort: Option<Effort>,
        #[arg(
            long,
            value_name = "WORKER",
            help = "Only for sessions of this worker, by the name the factory gave it, or default for the one with no name; an effort without it is for every worker"
        )]
        worker: Option<String>,
        #[arg(long, alias = "why", default_value = "", help = "Why it is set")]
        note: String,
    },
    #[command(
        about = "List what is set, the narrowest first, with who set it, when and why",
        after_help = "What a run set is listed while that run is open, and what a unit has until it is done or dropped. A model set before the factory pinned its worker's model is listed with why it no longer applies."
    )]
    List,
    #[command(
        about = "Take back what is set for the open run, a kind of unit or one unit, so the next wider setting counts again",
        after_help = "Without --model or --effort it takes back both, and without --worker what is set for any worker."
    )]
    Clear {
        #[command(flatten)]
        of: SettingsOf,
        #[arg(long, help = "Take back the model")]
        model: bool,
        #[arg(long, help = "Take back the effort")]
        effort: bool,
        #[arg(
            long,
            value_name = "WORKER",
            help = "Take back only what was set with this --worker"
        )]
        worker: Option<String>,
        #[arg(long, alias = "why", default_value = "", help = "Why it is taken back")]
        note: String,
    },
}

impl SettingsCommand {
    pub fn owner_act(&self) -> Option<OwnerAct<'_>> {
        let (action, note) = match self {
            SettingsCommand::Set { note, .. } => (OwnerAction::SetSettings, note),
            SettingsCommand::List => return None,
            SettingsCommand::Clear { note, .. } => (OwnerAction::ClearSettings, note),
        };
        Some(OwnerAct { action, note })
    }
}
