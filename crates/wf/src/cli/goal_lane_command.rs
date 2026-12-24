use clap::Subcommand;
use tracker::OwnerAction;

use super::OwnerAct;
use super::parsers::{parse_label, parse_reading};

#[derive(Debug, Subcommand)]
pub enum GoalLaneCommand {
    #[command(about = "Start a lane in the open run that works one label until its goal is met")]
    Start {
        #[arg(
            value_name = "NAME",
            help = "What to call the lane: lowercase letters, digits and dashes, such as trim-tests; no other goal lane of the run may have it"
        )]
        name: String,
        #[arg(long, value_name = "LABEL", value_parser = parse_label, help = "The one label whose units the lane takes, whatever labels the run's other lanes take")]
        label: String,
        #[arg(
            long,
            help = "What the lane is to reach, in a sentence, such as \"a full check's tests take under 1475 processor seconds\""
        )]
        goal: String,
        #[arg(
            long,
            help = "Which of the factory's kinds of lane it is, which says what it takes next; the factory's first unless set"
        )]
        kind: Option<String>,
        #[arg(long, value_name = "NUMBER", allow_hyphen_values = true, value_parser = parse_reading, help = "What the number the goal is about reads now")]
        reading: Option<f64>,
        #[arg(
            long,
            alias = "why",
            help = "Why the run needs the lane, and this goal"
        )]
        note: String,
    },
    #[command(
        about = "Replace a lane's goal; the lane and its unit in flight go on as they were",
        after_help = "The readings start again with the new goal, since they may be of another number. With --same-number they are kept."
    )]
    Goal {
        #[arg(value_name = "NAME", help = "The lane's name")]
        name: String,
        #[arg(value_name = "GOAL", help = "The new goal, in a sentence")]
        goal: String,
        #[arg(
            long,
            help = "The new goal is about the same number, so the readings made so far are kept"
        )]
        same_number: bool,
        #[arg(long, value_name = "NUMBER", allow_hyphen_values = true, value_parser = parse_reading, help = "What the number the new goal is about reads now")]
        reading: Option<f64>,
        #[arg(long, alias = "why", help = "Why the new goal is the better one")]
        note: String,
    },
    #[command(about = "Record what the number a lane's goal is about reads now")]
    Reading {
        #[arg(value_name = "NAME", help = "The lane's name")]
        name: String,
        #[arg(value_name = "NUMBER", allow_hyphen_values = true, value_parser = parse_reading, help = "The number as measured, such as 1475")]
        value: f64,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "How it was measured, or what moved it"
        )]
        note: String,
    },
    #[command(
        about = "End a lane once its unit in flight is through; units still queued under its label go to the run's other lanes"
    )]
    End {
        #[arg(value_name = "NAME", help = "The lane's name")]
        name: String,
        #[arg(long, alias = "why", default_value = "", help = "Why the lane ends")]
        note: String,
    },
}

impl GoalLaneCommand {
    pub fn owner_act(&self) -> OwnerAct<'_> {
        let (action, note) = match self {
            GoalLaneCommand::Start { note, .. } => (OwnerAction::StartGoalLane, note),
            GoalLaneCommand::Goal { note, .. } => (OwnerAction::SetLaneGoal, note),
            GoalLaneCommand::Reading { note, .. } => (OwnerAction::ReadLaneGoal, note),
            GoalLaneCommand::End { note, .. } => (OwnerAction::EndGoalLane, note),
        };
        OwnerAct { action, note }
    }
}
