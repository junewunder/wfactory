use clap::Subcommand;

use super::parsers::parse_scratch_name;

#[derive(Debug, Subcommand)]
pub enum ScratchCommand {
    #[command(
        about = "Make a fresh folder and print its path",
        after_help = "Each call makes another folder, also when one session makes two of the same name at the same moment."
    )]
    New {
        #[arg(value_parser = parse_scratch_name, help = "What the folder is called, such as calls: its path ends with this name")]
        name: String,
    },
    #[command(
        about = "Print the path of this checkout's folder of that name, made if it is not there",
        after_help = "Every session in one checkout gets the same folder, so a later one finds what an earlier one left. Another work tree of the repository has a folder of its own. Run it in the checkout."
    )]
    Shared {
        #[arg(value_parser = parse_scratch_name, help = "What the folder is called, the same for the session that leaves files and the one that looks for them")]
        name: String,
    },
    #[command(
        about = "List the folders with their size, when each was last used and which session made it",
        after_help = "The last use is the last change of anything in the folder or, for a shared one, the last time its path was asked for if that is later. With --json it prints one object with folders, each with path, kind (new or shared), name, checkout, made_by and made_at (each null when it is not known), last_use (null when the folder could not be read), bytes, unread and unread_because."
    )]
    List,
}

impl ScratchCommand {
    pub fn name(&self) -> &'static str {
        match self {
            ScratchCommand::New { .. } => "scratch new",
            ScratchCommand::Shared { .. } => "scratch shared",
            ScratchCommand::List => "scratch list",
        }
    }

    pub(super) fn only_reads(&self) -> bool {
        matches!(self, ScratchCommand::List)
    }
}
