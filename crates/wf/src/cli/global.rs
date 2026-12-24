use std::path::PathBuf;

use clap::Args;
use strum::IntoEnumIterator;
use tracker::{Acting, OWNER_ACTOR, OwnerAction};

use crate::logging::Verbosity;

#[derive(Debug, Clone, Args)]
pub struct Global {
    #[arg(
        long,
        global = true,
        env = "WF_STATE_DIR",
        help = "Directory holding the state and the log; defaults to .wf at the top of the main git checkout, the same from any of its worktrees, else ./.wf"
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
    #[arg(
        long,
        global = true,
        value_name = "NAME",
        help = "Who runs an owner's command, owner when left out: the log names them, and anyone but owner must say why with --note"
    )]
    pub by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerAct<'a> {
    pub action: OwnerAction,
    pub note: &'a str,
}

impl Global {
    pub fn acting(&self, act: Option<OwnerAct<'_>>) -> anyhow::Result<Acting> {
        let by = self.by.as_deref().unwrap_or(OWNER_ACTOR);
        match act {
            Some(act) => Ok(Acting::new(by, act.note)?),
            None if by == OWNER_ACTOR => Ok(Acting::default()),
            None => anyhow::bail!(
                "this command does not record who runs it, so it takes no --by {by}: run it without --by, which is for {}",
                OwnerAction::iter()
                    .map(|action| action.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    pub fn verbosity(&self) -> Verbosity {
        Verbosity {
            verbose: self.verbose,
            quiet: self.quiet,
        }
    }
}
