use crate::install::OwnApp;

#[derive(Debug, Clone, Default, PartialEq, Eq, clap::Args)]
pub struct HarnessAnythingAsked {
    #[arg(
        long,
        help = "Put the skill into your own settings of Claude Code and Codex, so that every session finds it in any repository"
    )]
    pub install: bool,
    #[arg(
        long = "app",
        value_name = "APP",
        requires = "install",
        help = "Install it for this app alone; repeat it for each. Without it, each of the two that has settings on this machine"
    )]
    pub apps: Vec<OwnApp>,
}
