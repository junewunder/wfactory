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
        about = "Show each personal setting this factory accepts, its value and where it came from",
        after_help = r#"Use ~/.config/wf/personal.toml beside machine.toml ($XDG_CONFIG_HOME/wf/personal.toml when set), outside the checkout. Put settings under [all] for all projects or [repo."OWNER/REPO"] for the GitHub repository of the factory's remote. For example, where show_pr_usage is declared:

[all]
show_pr_usage = false

[repo."OWNER/REPO"]
show_pr_usage = true

The factory's default comes first, then all projects, then this repository. The environment variable shown here wins over all three. Use true or false for a boolean. A run keeps the values it starts with. Use these settings only for values safe to show and pass to jobs."#
    )]
    Personal,
    #[command(
        about = "Set the model, the effort, the worker or the share of a plan's usage at which lanes pause, for the open run, a kind of unit or one unit",
        after_help = "Without --kind or --unit it is for the open run, and ends with it. Setting a value again replaces it.\n\nA factory can pin a worker's model, and then the model changes by a pull request and is refused here; its effort can still be set.\n\n--use-worker sends sessions to another of the factory's workers, from the next one that starts, also one that waits for a paused plan. Such a session begins a new conversation in the same work tree. A step for which the program names a worker, or continues the conversation of one it named, stays there, and a model set for one worker is not passed to another. A factory can keep this choice to itself, and then says how to choose.\n\n--pause-below takes the place of the factory's pause_below. For one unit the level set with --unit counts, then the one for its --kind, then the run's, then the factory's. A lane paused under the run's level still takes a queued unit whose own level lets it start, and only such a unit. One whose own level is over what is left is passed over, status says why, and the lane takes the next. Later sessions of a unit go by its level too. In a factory whose workers use more than one plan, no unit is passed over: its session waits when its own plan is below its level. Lanes and landers read it at each look, so one that is paused goes on within a minute once more than the level is left, and a higher level stops new sessions only: what runs finishes. At 0 nothing is kept back, and lanes still pause when the provider refuses a session."
    )]
    Set {
        #[command(flatten)]
        of: SettingsOf,
        #[arg(
            long,
            value_name = "MODEL",
            required_unless_present_any = ["effort", "pause_below", "use_worker"],
            help = "The model, as the worker's program takes it: a full id, since a provider can change what an alias such as opus means between two sessions; in a factory with more than one worker it needs --worker"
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
        #[arg(
            long,
            value_name = "WORKER",
            help = "Run sessions for which the program names no worker on this one, by the name the factory gave it, or default for the one with no name"
        )]
        use_worker: Option<String>,
        #[arg(
            long,
            value_name = "PERCENT",
            value_parser = clap::value_parser!(u32).range(0..=100),
            conflicts_with = "worker",
            help = "Start no session while less than this percent of a plan's 5-hour window is left, 0 to 100"
        )]
        pause_below: Option<u32>,
        #[arg(
            long,
            value_name = "PROVIDER",
            requires = "pause_below",
            help = "Set the pause level for this provider alone, claude or codex, over one set for all of them"
        )]
        provider: Option<String>,
        #[arg(long, alias = "why", default_value = "", help = "Why it is set")]
        note: String,
    },
    #[command(
        about = "List what is set, the narrowest first, with who set it, when and why",
        after_help = "What a run set is listed while that run is open, and what a unit has until it is done or dropped. A setting that the factory's code no longer lets count, such as a model set before its worker's model was pinned, is listed with why it no longer applies."
    )]
    List,
    #[command(
        about = "Take back what is set for the open run, a kind of unit or one unit, so the next wider setting counts again",
        after_help = "Without --model, --effort, --use-worker or --pause-below it takes back all of them, without --worker what is set for any worker, and without --provider what is set for any provider."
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
            conflicts_with = "worker",
            help = "Take back which worker sessions run on, so the program's choice or the default counts again"
        )]
        use_worker: bool,
        #[arg(
            long,
            help = "Take back the pause level, so the next wider one counts again"
        )]
        pause_below: bool,
        #[arg(
            long,
            value_name = "WORKER",
            help = "Take back only what was set with this --worker"
        )]
        worker: Option<String>,
        #[arg(
            long,
            value_name = "PROVIDER",
            conflicts_with_all = ["model", "effort", "worker", "use_worker"],
            help = "Take back only the pause level set with this --provider"
        )]
        provider: Option<String>,
        #[arg(long, alias = "why", default_value = "", help = "Why it is taken back")]
        note: String,
    },
}

impl SettingsCommand {
    pub fn owner_act(&self) -> Option<OwnerAct<'_>> {
        let (action, note) = match self {
            SettingsCommand::Set { note, .. } => (OwnerAction::SetSettings, note),
            SettingsCommand::List | SettingsCommand::Personal => return None,
            SettingsCommand::Clear { note, .. } => (OwnerAction::ClearSettings, note),
        };
        Some(OwnerAct { action, note })
    }
}
