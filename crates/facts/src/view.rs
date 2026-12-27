use std::process::ExitCode;

use clap::{ArgMatches, Command};
use wf::Handler::WithoutStore;
use wf::{Factory, Hand, SignedDuration};

use crate::kept::Keeping;
use crate::views::{forget_the_old, views};

const FAILED: u8 = 1;
const FORGET_THE_OLD: &str = "forget-old-sessions";
const LOOKS_FOR_THE_OLD_EVERY: SignedDuration = SignedDuration::from_hours(24);

#[derive(Clone, Copy)]
pub struct View {
    pub declare: fn() -> Command,
    pub run: fn(&ArgMatches, &Hand<'_, ()>) -> anyhow::Result<ExitCode>,
}

pub fn register<K: Keeping>(factory: Factory) -> Factory {
    register_with::<K>(factory, &[])
}

pub fn register_with<K: Keeping>(factory: Factory, added: &[View]) -> Factory {
    let views = views::<K>();
    let factory = factory.subcommands(
        Command::new("facts")
            .about("What each session did, what it checked and how it ended, whoever started it, what is kept of it, where its time went, what it loaded at its start, what it read again after its conversation was compacted, which sessions made each merged change, and how much of it was rewritten soon after")
            .after_help("Reads the transcripts of Claude Code and the histories of Codex of this checkout and its worktrees, and the log. The facts of each session are kept in session-facts in the state directory, readable only by the user who created it, so they outlast a transcript the app deletes and the next command reads only what is new. facts week prints one short page of them. None holds a prompt, a command, its output or the content of a file. Only facts find shows words of a session, and keeps an index of them. facts time, facts start and facts compactions read the transcripts anew each time and keep nothing. facts time names the programs, subcommands and flags of the commands that took the most time, without their values. facts compactions names files, but no content. facts rework reads git's history and no session, and facts changes, facts list and facts show ask GitHub which pull requests were merged. facts kept lists what else holds something of a session, and facts forget removes it. facts export writes figures that can be shared to a file, and sends nothing."),
        FAILED,
        views
            .iter()
            .chain(added)
            .map(|view| ((view.declare)(), WithoutStore(view.run))),
    );
    match K::FORGET_AFTER {
        Some(_) => factory.every(FORGET_THE_OLD, LOOKS_FOR_THE_OLD_EVERY, forget_the_old::<K>),
        None => factory,
    }
}
