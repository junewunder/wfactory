use std::path::PathBuf;

use clap::Subcommand;

pub const DEV_ABOUT: &str = "Start, show or stop a dev server of this checkout by its name, or list and stop those of every checkout. A checkout has at most one of each, and it runs on when the session that started it ends. Each of these commands first stops every server whose checkout is gone, which is one whose folder is missing while git no longer lists the work tree, and says so on stderr";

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
        about = "List the dev servers that run in every checkout of this repository: name, checkout, branch, since when, memory in use and when the log last grew",
        after_help = "A quiet log does not mean that nobody uses the server, so none is stopped for it. With --json it prints a list, each with server, checkout, this_checkout, branch (null on a detached commit), job, state, since, memory_in_use, log and log_last_grew (null while the log is empty)."
    )]
    List,
    #[command(
        about = "Stop a dev server and every process it started: this checkout's unless --checkout names another, or with --others all but this checkout's"
    )]
    Stop {
        #[arg(
            value_name = "SERVER",
            required_unless_present = "others",
            help = "The dev server's name"
        )]
        name: Option<String>,
        #[arg(
            long,
            value_name = "FOLDER",
            help = "Stop the server of the checkout at this folder, as list prints it"
        )]
        checkout: Option<PathBuf>,
        #[arg(
            long,
            conflicts_with_all = ["name", "checkout"],
            help = "Stop every dev server of the other checkouts, and leave this checkout's running"
        )]
        others: bool,
    },
}

impl DevCommand {
    pub fn command(name: &'static str) -> clap::Command {
        DevCommand::augment_subcommands(clap::Command::new(name).about(DEV_ABOUT))
            .subcommand_required(true)
            .arg_required_else_help(true)
    }
}
