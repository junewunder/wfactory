mod list;
mod show;

use std::path::PathBuf;

use clap::{Arg, ArgAction, ArgMatches, value_parser};

use crate::view::View;

pub const VIEWS: &[View] = &[list::VIEW, show::VIEW];

const TRANSCRIPTS: &str = "transcripts";

fn transcripts_arg() -> Arg {
    Arg::new(TRANSCRIPTS)
        .long(TRANSCRIPTS)
        .value_name("DIR")
        .action(ArgAction::Append)
        .value_parser(value_parser!(PathBuf))
        .help("Also read the .jsonl transcripts in this folder and every folder below it, such as those of a removed worktree under ~/.claude/projects. Give it again for more folders")
}

fn folders(asked: &ArgMatches) -> Vec<PathBuf> {
    asked
        .get_many::<PathBuf>(TRANSCRIPTS)
        .unwrap_or_default()
        .cloned()
        .collect()
}
