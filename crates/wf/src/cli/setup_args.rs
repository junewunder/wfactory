use std::path::PathBuf;

use crate::install::OwnApp;

#[derive(Debug, clap::Args)]
#[group(skip)]
#[command(group = clap::ArgGroup::new("form").required(true).args(["private", "share"]))]
pub struct SetupAsked {
    #[arg(
        long,
        help = "Keep the harness to yourself: its file in the state directory, its server in your own settings of Claude Code and Codex"
    )]
    pub private: bool,
    #[arg(
        long,
        help = "Move the private file and its guides into the checkout this runs in, to commit"
    )]
    pub share: bool,
    #[arg(
        long = "app",
        value_name = "APP",
        conflicts_with = "share",
        help = "Set up this app alone; repeat it for each. Without it, each of the two that has settings on this machine"
    )]
    pub apps: Vec<OwnApp>,
    #[arg(
        long,
        value_name = "SHA256SUMS",
        conflicts_with = "share",
        help = "Run the wf of the release this file came from, as write-launcher pins one. Without it, the wf that runs this command"
    )]
    pub checksums: Option<PathBuf>,
}
