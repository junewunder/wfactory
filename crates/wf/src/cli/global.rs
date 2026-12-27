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
        help = "Show more of the log on stderr: -v shows info, -vv debug and -vvv trace. Without it, lane and lander show one short line per step on a terminal and info anywhere else, stack-lander shows info, and every other command only warnings, errors and why it waits"
    )]
    pub verbose: u8,
    #[arg(
        short,
        long,
        global = true,
        help = "Show only warnings and errors of the log on stderr, not why a command waits, in lane, lander and stack-lander too"
    )]
    pub quiet: bool,
    #[arg(
        long,
        global = true,
        value_name = "NAME",
        help = "Who runs a command on the operator's behalf. Omitting --by means --by operator. Any other name requires a reason with --note"
    )]
    pub by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerAct<'a> {
    pub action: OwnerAction,
    pub note: &'a str,
}

pub(crate) fn stored_actor(by: &str) -> &str {
    match by {
        "operator" => OWNER_ACTOR,
        OWNER_ACTOR => {
            crate::output::step("warning: --by owner is deprecated, use --by operator");
            OWNER_ACTOR
        }
        other => other,
    }
}

impl Global {
    pub(super) fn actor(&self) -> &str {
        self.by.as_deref().map_or(OWNER_ACTOR, stored_actor)
    }

    pub fn acting(&self, act: Option<OwnerAct<'_>>) -> anyhow::Result<Acting> {
        let by = self.actor();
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
