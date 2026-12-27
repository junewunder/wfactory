use super::{
    Command, FactoryCommand, MachineCommand, ReportCommand, ScratchCommand, SettingsCommand,
    TreesCommand,
};
use crate::no_state::WhereNoStateIs;

impl FactoryCommand {
    pub fn where_no_state_is(&self) -> WhereNoStateIs {
        let answers_without_state = match self {
            FactoryCommand::Unapproved(_)
            | FactoryCommand::Settings(SettingsCommand::Personal)
            | FactoryCommand::Update(_)
            | FactoryCommand::Hosts(_) => true,
            FactoryCommand::MergeHere(_)
            | FactoryCommand::StopMerging(_)
            | FactoryCommand::Restart(_)
            | FactoryCommand::Trees {
                command: None | Some(TreesCommand::Clean { .. }),
            } => {
                return WhereNoStateIs::Fails;
            }
            FactoryCommand::Wf(command) => return command.where_no_state_is(),
            _ => false,
        };
        fails_if(self.only_reads_what_is_recorded() && !answers_without_state)
    }
}

impl Command {
    pub fn where_no_state_is(&self) -> WhereNoStateIs {
        if matches!(
            self,
            Command::Log(_) | Command::Report(ReportCommand::Tools(_))
        ) {
            return WhereNoStateIs::FailsUnlessThereIsALog;
        }
        if matches!(self, Command::Scratch(ScratchCommand::List)) {
            return WhereNoStateIs::FailsUnlessThereIsScratch;
        }
        let answers_without_state = matches!(
            self,
            Command::RepoChecks(_)
                | Command::Report(ReportCommand::Instructions(_) | ReportCommand::HeavyCommands(_))
                | Command::StateDir
                | Command::Machine(MachineCommand::Show)
        );
        fails_if(self.only_reads_what_is_recorded() && !answers_without_state)
    }
}

fn fails_if(needs_state: bool) -> WhereNoStateIs {
    if needs_state {
        WhereNoStateIs::Fails
    } else {
        WhereNoStateIs::MakesOne
    }
}
