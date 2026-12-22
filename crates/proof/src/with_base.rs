use std::ffi::OsString;
use std::path::Path;

use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};

use crate::borrowed::Tree;
use crate::command::{HeldSignals, status_of};
use crate::git;

const BASE: &str = "base";
const PATH: &str = "path";
const COMMAND: &str = "command";

pub struct WithBase<'a> {
    pub base: &'a str,
    pub paths: &'a [OsString],
    pub command: &'a [OsString],
}

pub fn command() -> Command {
    Command::new("with-base")
        .about("Run a command on the candidate with some paths as they were at the base, then put the tree back")
        .long_about("Run a command on the checked-out candidate with some paths as they were at the base, then put the tree and index back, also when the command fails.\n\nThe tree must be clean. A named path the base lacks does not exist while the command runs. HEAD stays at the candidate. Afterwards, whatever the command changed or added is undone too, except in files git ignores, such as build output. Processes the command leaves running in its process group are killed before the tree is put back.\n\nExits with the command's status, or with 75 when there is no answer: an unknown revision, a tree that is not clean or could not be put back, a process left running that could not be killed, or a command that could not start or was ended by a signal.")
        .arg(
            Arg::new(BASE)
                .long(BASE)
                .value_name("REV")
                .required(true)
                .help("The revision to take the named paths from"),
        )
        .arg(
            Arg::new(PATH)
                .long(PATH)
                .value_name("PATH")
                .required(true)
                .num_args(1..)
                .action(ArgAction::Append)
                .value_parser(value_parser!(OsString))
                .help("A file or directory to take from the base, relative to the current directory and taken literally, never as a pattern"),
        )
        .arg(
            Arg::new(COMMAND)
                .value_name("COMMAND")
                .required(true)
                .num_args(1..)
                .last(true)
                .value_parser(value_parser!(OsString))
                .help("The command and its arguments, run in the current directory with no input"),
        )
}

pub fn run(matches: &ArgMatches) -> anyhow::Result<u8> {
    let words = |name: &str| -> Vec<OsString> {
        matches
            .get_many::<OsString>(name)
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    };
    let base = matches
        .get_one::<String>(BASE)
        .context("with-base needs --base")?;
    let dir = std::env::current_dir().context("cannot read the current directory")?;
    with_base(
        &dir,
        &WithBase {
            base,
            paths: &words(PATH),
            command: &words(COMMAND),
        },
    )
}

pub fn with_base(dir: &Path, asked: &WithBase<'_>) -> anyhow::Result<u8> {
    anyhow::ensure!(
        !asked.paths.is_empty(),
        "name at least one path to take from the base"
    );
    let base = git::commit(dir, asked.base)?;
    let tree = Tree::clean(dir)?;
    let candidate = tree.candidate().to_owned();
    let span = tracing::info_span!("proof.with_base", base, candidate);
    let _entered = span.enter();
    let borrowed = tree.borrows(dir, &base, asked.paths)?;
    let mut signals = HeldSignals::hold()?;
    let ran = borrowed
        .write(dir, &base, asked.paths)
        .and_then(|()| status_of(dir, asked.command, &mut signals));
    let put_back = borrowed.put_back();
    let how = match &ran {
        Ok(status) => format!("the command exited with {status}"),
        Err(error) => format!("{error:#}"),
    };
    tracing::debug!(name: "proof.with_base.end", ran = how, put_back = put_back.is_ok(), "proof.with_base.end");
    put_back.with_context(|| {
        format!("could not put the tree back at the candidate {candidate} (before that, {how})")
    })?;
    ran
}
