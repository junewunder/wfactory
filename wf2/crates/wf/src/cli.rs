use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use serde::Serialize;

use crate::logging::Verbosity;
use crate::output::{Output, Render};

#[derive(Debug, Parser)]
#[command(
    name = "wf",
    about = "wfactory 2: a queue of tasks that agents claim, work and hand back"
)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Args)]
pub struct Global {
    #[arg(
        long,
        global = true,
        env = "WF_STATE_DIR",
        help = "Directory holding the state and the log; defaults to .wf at the top of the git checkout, else ./.wf"
    )]
    pub state_dir: Option<PathBuf>,
    #[arg(long, global = true, help = "Print one JSON value instead of text")]
    pub json: bool,
    #[arg(
        short,
        long,
        global = true,
        action = clap::ArgAction::Count,
        conflicts_with = "quiet",
        help = "Log more to stderr: -v for debug, -vv for trace"
    )]
    pub verbose: u8,
    #[arg(
        short,
        long,
        global = true,
        help = "Log only warnings and errors to stderr"
    )]
    pub quiet: bool,
}

impl Global {
    pub fn verbosity(&self) -> Verbosity {
        Verbosity {
            verbose: self.verbose,
            quiet: self.quiet,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(about = "Print every state machine as a mermaid stateDiagram-v2")]
    Machines,
    #[command(about = "Print the state directory this invocation resolves to")]
    StateDir,
}

impl Command {
    pub fn name(&self) -> &'static str {
        match self {
            Command::Machines => "machines",
            Command::StateDir => "state-dir",
        }
    }
}

#[derive(Debug, Serialize)]
struct StateDir {
    state_dir: PathBuf,
}

impl Render for StateDir {
    fn human(&self) -> String {
        self.state_dir.display().to_string()
    }
}

#[derive(Debug, Serialize)]
struct Diagram {
    name: &'static str,
    mermaid: String,
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Diagrams(Vec<Diagram>);

impl Render for Diagrams {
    fn human(&self) -> String {
        self.0
            .iter()
            .map(|diagram| format!("%% {}\n{}", diagram.name, diagram.mermaid))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub fn execute(command: &Command, state_dir: &Path, out: Output) -> anyhow::Result<()> {
    match command {
        Command::Machines => out.show(&Diagrams(
            machines::diagrams()
                .into_iter()
                .map(|(name, mermaid)| Diagram { name, mermaid })
                .collect(),
        )),
        Command::StateDir => out.show(&StateDir {
            state_dir: state_dir.to_path_buf(),
        }),
    }
}
