use std::process::ExitCode;

use clap::{ArgMatches, Command};
use wf::Handler::WithoutStore;
use wf::{Factory, Hand};

use crate::views::VIEWS;

const FAILED: u8 = 1;

#[derive(Clone, Copy)]
pub struct View {
    pub declare: fn() -> Command,
    pub run: fn(&ArgMatches, &Hand<'_, ()>) -> anyhow::Result<ExitCode>,
}

pub fn register(factory: Factory) -> Factory {
    register_with(factory, &[])
}

pub fn register_with(factory: Factory, added: &[View]) -> Factory {
    factory.subcommands(
        Command::new("facts")
            .about("What each session did, what it checked and how it ended, whoever started it")
            .after_help("Reads Claude Code's transcripts of this checkout and its worktrees, and the log. Each fact is worked out when asked for and kept nowhere, and none holds a prompt, a command, its output or the content of a file."),
        FAILED,
        VIEWS
            .iter()
            .chain(added)
            .map(|view| ((view.declare)(), WithoutStore(view.run))),
    )
}
