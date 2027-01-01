use clap::Subcommand;
use jobs::Limit;
use tracker::OwnerAction;

use super::OwnerAct;

const LIMIT_HELP: &str = "The limit as the file spells it: memory_reserve, or slots.<name> for a slot, such as slots.heavy";

#[derive(Debug, Subcommand)]
pub enum MachineCommand {
    #[command(
        about = "Show each limit this machine's file sets, how much of it is in use, and who last changed it and why",
        after_help = "Of memory_reserve, what is in use is how far the available memory is below it. A slot can have more jobs than it admits after its limit was lowered. A limit that was unset stays listed with its last change. A limit set for a while says until when it holds and what follows. A limit edited in the file by hand says that it differs from the last change on record. job room shows what holds the memory and who holds each slot."
    )]
    Show,
    #[command(
        about = "Set one limit in this machine's file, making the file if there is none",
        after_help = "Every factory on the machine reads the file each time it asks for room, so a job that waits sees the change at its next look, with nothing to restart. A lower limit stops no job: it holds back the next.\n\nThe new file is checked with the code that reads it before it replaces the old one in one step, and its comments, order and other lines stay. This factory's log has the change as owner.acted, and machine.changes.json beside the file keeps the last change of each limit, whichever factory made it.\n\nWith --until the value holds until then, and after it the lasting one does again, with no process needed to put it back and also when the machine was off at that time. Set for a while twice, it still returns to the lasting value. Such a value is kept in machine.for-a-while.json beside the file, and the file itself stays as it is, so a wf build from before --until goes by the lasting value. Setting the limit without --until, or unsetting it, replaces both values. To go back early, set the lasting value again."
    )]
    Set {
        #[arg(value_name = "LIMIT", help = LIMIT_HELP)]
        limit: Limit,
        #[arg(
            value_name = "VALUE",
            help = "For memory_reserve the free memory to keep back, such as 512M or 4G, or 0 for none; for a slot how many jobs it admits at once, such as 2"
        )]
        value: String,
        #[arg(
            long,
            visible_alias = "for",
            value_name = "TIME",
            value_parser = crate::up::parse_limit_end,
            help = "Until when it holds, after which the lasting value does again: a length such as 2h, a time of day such as 18:00, the next one to come in this machine's time zone, or a date and time such as 2026-12-10T18:00; without it, the value lasts"
        )]
        until: Option<crate::up::Until>,
        #[arg(long, alias = "why", default_value = "", help = "Why it is changed")]
        note: String,
    },
    #[command(
        about = "Take one limit out of this machine's file",
        after_help = "Without memory_reserve in the file, each factory keeps back its own reserve. A slot the file does not name admits as many jobs as the factory says with Factory::slot, or every job where it says nothing. Comments stay, also the one behind the limit on its line."
    )]
    Unset {
        #[arg(value_name = "LIMIT", help = LIMIT_HELP)]
        limit: Limit,
        #[arg(long, alias = "why", default_value = "", help = "Why it is taken out")]
        note: String,
    },
}

impl MachineCommand {
    pub fn owner_act(&self) -> Option<OwnerAct<'_>> {
        let (action, note) = match self {
            MachineCommand::Show => return None,
            MachineCommand::Set { note, .. } => (OwnerAction::SetMachineLimit, note),
            MachineCommand::Unset { note, .. } => (OwnerAction::UnsetMachineLimit, note),
        };
        Some(OwnerAct { action, note })
    }

    pub fn name(&self) -> &'static str {
        match self {
            MachineCommand::Show => "machine show",
            MachineCommand::Set { .. } => "machine set",
            MachineCommand::Unset { .. } => "machine unset",
        }
    }
}
