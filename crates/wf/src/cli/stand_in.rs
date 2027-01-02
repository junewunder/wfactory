use std::process::ExitCode;

use super::{
    AtCommand, CacheCommand, Command, FactoryCommand, HostsCommand, JobCommand, MachineCommand,
    QuestionCommand, ScheduleCommand, SettingsCommand, TrackerCommand, TreesCommand,
};
use crate::factory::NO_VERDICT_EXIT;

pub const STAND_IN: &str = "stand-in-for-a-failed-build";
pub const FOR_ITS_RUN: &str = "answer-for-its-open-run";

#[derive(Debug, clap::Args)]
pub struct StandInArgs {
    #[arg(help = "The top of the checkout whose build would run the command")]
    pub checkout: std::path::PathBuf,
    #[arg(
        last = true,
        value_name = "COMMAND",
        help = "The command as it was typed after the factory's name"
    )]
    pub words: Vec<String>,
}

impl FactoryCommand {
    pub fn may_run_from_an_older_build(&self) -> bool {
        matches!(self, FactoryCommand::Down(_)) || self.only_reads_what_is_recorded()
    }

    pub fn may_run_from_the_open_runs_build(&self) -> bool {
        match self {
            FactoryCommand::Down(_)
            | FactoryCommand::Resize { .. }
            | FactoryCommand::GoalLane(_)
            | FactoryCommand::Settings(_)
            | FactoryCommand::Schedule(_)
            | FactoryCommand::Grant(_)
            | FactoryCommand::Guards(_)
            | FactoryCommand::Restart(_)
            | FactoryCommand::Hold(_)
            | FactoryCommand::GoOn { .. }
            | FactoryCommand::MergeHere(_)
            | FactoryCommand::StopMerging(_)
            | FactoryCommand::Attend { .. }
            | FactoryCommand::Clean(_)
            | FactoryCommand::RemoteBranches { .. }
            | FactoryCommand::Trees {
                command: None | Some(TreesCommand::Clean { .. }),
            }
            | FactoryCommand::Backup { .. }
            | FactoryCommand::Wf(
                Command::Tracker(_)
                | Command::Job(_)
                | Command::Cache(_)
                | Command::Scratch(_)
                | Command::Submit { .. },
            ) => true,
            _ => self.only_reads_what_is_recorded(),
        }
    }

    pub fn works_units_as(&self) -> Option<&'static str> {
        Some(match self {
            FactoryCommand::Lane(_) => "lane",
            FactoryCommand::Lander(_) => "lander",
            FactoryCommand::StackLander(_) => "stack-lander",
            FactoryCommand::HandOver { .. } => "hand-over",
            FactoryCommand::RepairNote { .. } => "repair-note",
            FactoryCommand::Up(_) => "up",
            FactoryCommand::Resize { .. } => "resize",
            FactoryCommand::GoalLane(_) => "goal-lane",
            FactoryCommand::Restart(_) => "restart",
            FactoryCommand::MergeHere(_) => "merge-here",
            _ => return None,
        })
    }

    pub fn exit_without_an_answer(&self) -> ExitCode {
        match self {
            FactoryCommand::RunCheck(_) => ExitCode::from(NO_VERDICT_EXIT),
            _ => ExitCode::FAILURE,
        }
    }

    pub(super) fn only_reads_what_is_recorded(&self) -> bool {
        match self {
            FactoryCommand::Status(_)
            | FactoryCommand::News(_)
            | FactoryCommand::Unapproved(_)
            | FactoryCommand::Why(_)
            | FactoryCommand::Session(_)
            | FactoryCommand::Usage
            | FactoryCommand::ReviewFindings
            | FactoryCommand::NeededChecks(_)
            | FactoryCommand::Verified { .. } => true,
            FactoryCommand::Schedule(command) => matches!(command, ScheduleCommand::List),
            FactoryCommand::Settings(command) => {
                matches!(command, SettingsCommand::List | SettingsCommand::Personal)
            }
            FactoryCommand::At(args) => matches!(args.command, Some(AtCommand::List)),
            FactoryCommand::Update(args) => args.check,
            FactoryCommand::Hosts(command) => matches!(command, HostsCommand::List),
            FactoryCommand::Wf(command) => command.only_reads_what_is_recorded(),
            FactoryCommand::Lane(_)
            | FactoryCommand::Lander(_)
            | FactoryCommand::StackLander(_)
            | FactoryCommand::HandOver { .. }
            | FactoryCommand::RepairNote { .. }
            | FactoryCommand::Mcp(_)
            | FactoryCommand::Install
            | FactoryCommand::Describe { .. }
            | FactoryCommand::DescribeForUp
            | FactoryCommand::Verify
            | FactoryCommand::Doctor(_)
            | FactoryCommand::TryTools(_)
            | FactoryCommand::Unused { .. }
            | FactoryCommand::Up(_)
            | FactoryCommand::Resize { .. }
            | FactoryCommand::GoalLane(_)
            | FactoryCommand::Grant(_)
            | FactoryCommand::Guards(_)
            | FactoryCommand::Down(_)
            | FactoryCommand::Restart(_)
            | FactoryCommand::Hold(_)
            | FactoryCommand::GoOn { .. }
            | FactoryCommand::MergeHere(_)
            | FactoryCommand::StopMerging(_)
            | FactoryCommand::Clean(_)
            | FactoryCommand::RemoteBranches { .. }
            | FactoryCommand::Trees { .. }
            | FactoryCommand::Backup { .. }
            | FactoryCommand::Restore(_)
            | FactoryCommand::Attend { .. }
            | FactoryCommand::Keep
            | FactoryCommand::Hook(_)
            | FactoryCommand::GitHook(_)
            | FactoryCommand::FetchBranch
            | FactoryCommand::CopyCalls { .. }
            | FactoryCommand::RunCheck(_)
            | FactoryCommand::Saw(_)
            | FactoryCommand::SettleFinding(_)
            | FactoryCommand::RunByPerson { .. }
            | FactoryCommand::AttachPicture(_)
            | FactoryCommand::NewTestsInACopy { .. }
            | FactoryCommand::SubmitReview(_)
            | FactoryCommand::BuildItself
            | FactoryCommand::StandIn(_)
            | FactoryCommand::AnswersForItsRun(_) => false,
        }
    }
}

impl Command {
    pub(super) fn only_reads_what_is_recorded(&self) -> bool {
        match self {
            Command::Find { .. }
            | Command::Log(_)
            | Command::Report(_)
            | Command::Checks(_)
            | Command::RepoChecks(_)
            | Command::StateDir => true,
            Command::Cache(CacheCommand::List | CacheCommand::Why { .. }) => true,
            Command::Cache(CacheCommand::Serve) => false,
            Command::Tracker(command) => command.only_reads(),
            Command::Job(command) => command.only_reads(),
            Command::Scratch(command) => command.only_reads(),
            Command::Machine(command) => matches!(command, MachineCommand::Show),
            Command::Submit { .. }
            | Command::Changes { .. }
            | Command::Machines
            | Command::HarnessAnything(_)
            | Command::Setup(_)
            | Command::WfToml
            | Command::TryChecks(_)
            | Command::WriteLauncher(_)
            | Command::WriteCrate(_)
            | Command::Remove(_)
            | Command::AnswerUpdate(_)
            | Command::SuperviseJob { .. }
            | Command::HoldForProcess { .. } => false,
        }
    }
}

impl JobCommand {
    fn only_reads(&self) -> bool {
        match self {
            JobCommand::List { .. }
            | JobCommand::Show { .. }
            | JobCommand::Earlier { .. }
            | JobCommand::Room => true,
            JobCommand::Start { .. }
            | JobCommand::Hold(_)
            | JobCommand::Release { .. }
            | JobCommand::Run { .. }
            | JobCommand::Stop { .. }
            | JobCommand::Observe { .. }
            | JobCommand::Wait { .. }
            | JobCommand::Sweep => false,
        }
    }
}

impl TrackerCommand {
    fn only_reads(&self) -> bool {
        match self {
            TrackerCommand::List(_)
            | TrackerCommand::Show(_)
            | TrackerCommand::Steps(_)
            | TrackerCommand::When(_)
            | TrackerCommand::Unchecked
            | TrackerCommand::Wait(_) => true,
            TrackerCommand::Question(command) => match command {
                QuestionCommand::List | QuestionCommand::Show { .. } => true,
                QuestionCommand::Add { .. } => false,
            },
            TrackerCommand::Add(_)
            | TrackerCommand::TakeUp { .. }
            | TrackerCommand::Label(_)
            | TrackerCommand::Prioritize(_)
            | TrackerCommand::Exempt(_)
            | TrackerCommand::Unexempt(_)
            | TrackerCommand::AskHolder(_)
            | TrackerCommand::Need(_)
            | TrackerCommand::Unneed(_)
            | TrackerCommand::Answer(_)
            | TrackerCommand::Withdraw(_)
            | TrackerCommand::Claim(_)
            | TrackerCommand::Renew(_)
            | TrackerCommand::Finish(_)
            | TrackerCommand::Release(_)
            | TrackerCommand::Escalate(_)
            | TrackerCommand::Requeue(_)
            | TrackerCommand::Note(_)
            | TrackerCommand::Tell(_)
            | TrackerCommand::Park(_)
            | TrackerCommand::Recall(_)
            | TrackerCommand::Unpark(_)
            | TrackerCommand::Undo(_)
            | TrackerCommand::Done(_)
            | TrackerCommand::Drop(_)
            | TrackerCommand::Edit(_) => false,
        }
    }
}
