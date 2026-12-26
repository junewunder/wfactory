use clap::Subcommand;

pub const DEV_ABOUT: &str = "Start, show or stop a dev server of this checkout by its name. A checkout has at most one of each, and it runs on when the session that started it ends";

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum DevCommand {
    #[command(
        about = "Start a dev server in this checkout, or find the one that already runs here, and wait until it is ready. Fails when it ended or is not ready in time. A factory that gives no way to tell gets its answer at once"
    )]
    Start {
        #[arg(value_name = "SERVER", help = "The dev server's name")]
        name: String,
        #[arg(
            long,
            help = "Give the server a new port where another program holds the one this checkout keeps. An open browser tab still points at the old one"
        )]
        replace_held_port: bool,
    },
    #[command(
        about = "Show whether a dev server runs in this checkout, since when, at which address, whether it has been ready since it started, where its log is and how the log ends"
    )]
    Show {
        #[arg(
            value_name = "SERVER",
            help = "The dev server's name, or every one the factory names when left out"
        )]
        name: Option<String>,
    },
    #[command(
        about = "Stop this checkout's dev server and every process it started, and leave those of other checkouts"
    )]
    Stop {
        #[arg(value_name = "SERVER", help = "The dev server's name")]
        name: String,
    },
}

impl DevCommand {
    pub fn command(name: &'static str) -> clap::Command {
        DevCommand::augment_subcommands(clap::Command::new(name).about(DEV_ABOUT))
            .subcommand_required(true)
            .arg_required_else_help(true)
    }
}
