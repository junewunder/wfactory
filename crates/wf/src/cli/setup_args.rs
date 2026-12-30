use std::collections::BTreeSet;
use std::path::PathBuf;
use std::str::FromStr;

use crate::install::OwnApp;

const NONE: &str = "none";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Accepted(pub BTreeSet<usize>);

impl FromStr for Accepted {
    type Err = String;

    fn from_str(text: &str) -> Result<Accepted, String> {
        if text == NONE {
            return Ok(Accepted::default());
        }
        let numbers = text.split(',').map(|number| number.trim().parse());
        numbers.collect::<Result<_, _>>().map(Accepted).map_err(|_| {
            format!("{text:?} names no proposals: give their numbers, such as 1,3,4, or {NONE} to decline them all")
        })
    }
}

#[derive(Debug, clap::Args)]
#[group(skip)]
#[command(group = clap::ArgGroup::new("form").args(["private", "share"]))]
pub struct SetupAsked {
    #[arg(
        long,
        value_name = "NUMBERS",
        conflicts_with = "share",
        help = "Write the numbered checks and jobs into wf.toml and guides into guides/, or with --private into those of your own. Give numbers such as 1,3,4 or none to decline them all. The other proposals shown are remembered in the same wf.toml as declined"
    )]
    pub accept: Option<Accepted>,
    #[arg(
        long,
        conflicts_with = "share",
        help = "Show every proposal and script to inspect, also those that are only counted without it. With --private it needs --accept"
    )]
    pub all: bool,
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
        requires = "private",
        conflicts_with = "share",
        help = "Set up this app alone; repeat it for each. Without it, each of the two that has settings on this machine"
    )]
    pub apps: Vec<OwnApp>,
    #[arg(
        long,
        value_name = "SHA256SUMS",
        requires = "private",
        conflicts_with = "share",
        help = "Run the wf of the release this file came from, as write-launcher pins one. Without it, the wf that runs this command"
    )]
    pub checksums: Option<PathBuf>,
}
