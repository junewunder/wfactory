use clap::{Args, Subcommand};
use tracker::OwnerAction;

use super::OwnerAct;

#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct AtArgs {
    #[command(subcommand)]
    pub command: Option<AtCommand>,
    #[command(flatten)]
    pub plan: Option<PlanArgs>,
}

#[derive(Debug, Args)]
pub struct PlanArgs {
    #[arg(value_name = "TIME", value_parser = crate::up::parse_planned_time, help = "When it runs: a time of day such as 02:00, the next one to come, a date and time such as 2026-12-10T02:00, or a length from now such as 8h")]
    pub time: crate::up::Until,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why it is planned; the command gets it as its own --note when it is given none"
    )]
    pub note: String,
    #[arg(
        last = true,
        required = true,
        value_name = "COMMAND",
        help = "The command as you would type it after the factory's name, such as up --lanes 2"
    )]
    pub words: Vec<String>,
}

#[derive(Debug, Subcommand)]
pub enum AtCommand {
    #[command(
        about = "List the planned commands: when each runs or ran, where it stands, who planned it and why",
        after_help = "A command is planned, running, done, failed, missed, cancelled, dismissed or planned_again. For one that ended, the line below it says why, and names the file that holds what it printed. A command whose process is gone without a word is listed as failed, and one still planned an hour past its time as missed."
    )]
    List,
    #[command(about = "Cancel a planned command that has not started: it never runs")]
    Cancel {
        #[arg(help = "The planned command's id, as at list shows it")]
        id: i64,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why it is not to run after all"
        )]
        note: String,
    },
    #[command(
        about = "Dismiss a planned command that failed or was missed: status no longer lists it under what waits on the operator",
        after_help = "Nothing is run again. Planning the same command again settles it too, whatever its reason says."
    )]
    Dismiss {
        #[arg(help = "The planned command's id, as status and at list show it")]
        id: i64,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why nothing more is to be done about it"
        )]
        note: String,
    },
    #[command(hide = true)]
    Run { id: i64 },
}

impl AtArgs {
    pub fn owner_act(&self) -> Option<OwnerAct<'_>> {
        let (action, note) = match (&self.command, &self.plan) {
            (Some(AtCommand::Cancel { note, .. }), _) => (OwnerAction::CancelPlannedCommand, note),
            (Some(AtCommand::Dismiss { note, .. }), _) => {
                (OwnerAction::DismissPlannedCommand, note)
            }
            (None, Some(plan)) => (OwnerAction::PlanCommand, &plan.note),
            _ => return None,
        };
        Some(OwnerAct { action, note })
    }
}
