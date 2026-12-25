mod case;
mod past_calls;
mod report;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{Arg, ArgMatches, Command, value_parser};
use wf::Handler::WithoutStore;
use wf::guard::Guard;
use wf::{Factory, Hand};

use self::past_calls::{Logged, checkouts_then, each_session};
use self::report::{Around, Tried};

const COMMAND: &str = "guard";
const TRY: &str = "try";
const NAME: &str = "name";
const CASE: &str = "case";
const FAILED: u8 = 1;

pub fn register(factory: Factory) -> Factory {
    let command =
        Command::new(COMMAND).about("The guards this factory asks before a tool call runs");
    factory.subcommands(command, FAILED, [(try_command(), WithoutStore(run))])
}

fn try_command() -> Command {
    Command::new(TRY)
        .about("Show which calls of past sessions a guard would have stopped, before you switch it on")
        .arg(
            Arg::new(NAME)
                .value_name("NAME")
                .required(true)
                .help("The guard, by the name it was declared with"),
        )
        .arg(
            Arg::new(CASE)
                .long(CASE)
                .value_name("FILE")
                .value_parser(value_parser!(PathBuf))
                .help("Write the first shown call that the guard stops in its public form too into this new file, as an example for the guard's own examples"),
        )
        .after_help("It asks the guard about each recorded call: those of sessions someone opened from Claude Code's transcripts of this checkout and its worktrees, subagents' included, and those of lanes and their reviewers from the log. It runs none of them, changes no file but FILE, and logs no guard.fired.\n\nA guard is judged on the words of a call and the folder it ran in. One that also looks at the state, such as at uncommitted files, cannot be answered for the past: the calls it would have looked into are counted as depending on the state then.\n\nA path in a checkout is counted from the checkout the call was made in, even one removed since: those git lists, those the log names, units' work trees and Claude Code's own worktrees are known. Where another folder around an edited file may have been a checkout too, since no commit ever had a file in it, and the guard would have stopped the edit there, the call is counted as depending on which folders were checkouts then.\n\nThe log does not say how a lane's call ended, and keeps only the start of a long one. A shell command cut short there is not judged, and of another call cut short only the edited file is known.\n\nAt most ten examples are shown, each from another session, those with different words first and then the newest. With --case, words and paths not known to be public are replaced by stand-ins, so read the file before you add it.\n\nIn a test, hold wf::guard::faults(factory.guards()) empty: it tries each guard on its own examples, and nothing else runs it.")
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let name = asked.get_one::<String>(NAME).context("name a guard")?;
    let guard = named(name, hand.guards())?;
    let case = asked.get_one::<PathBuf>(CASE);
    if let Some(file) = case {
        refuse_one_that_is_there(file)?;
    }
    let logged = Logged::read(hand.state_dir())?;
    let checkouts = checkouts_then(hand, &logged)?;
    let mut tried = Tried::of(guard, &checkouts);
    let not_read = each_session(hand, &logged, |session| tried.judge(session))?;
    let written = case
        .map(|file| {
            case::write(file, guard, &checkouts, &tried.in_order()).map(|()| file.as_path())
        })
        .transpose();
    let around = Around {
        not_read: &not_read,
        secrets: &lane::secrets_near([hand.root()?]),
        case: written.as_ref().ok().copied().flatten(),
    };
    hand.show(&tried.human(&around), &tried.json(&around))?;
    written.map(|_| ExitCode::SUCCESS)
}

fn named<'g>(name: &str, guards: &'g [Guard]) -> anyhow::Result<&'g Guard> {
    if let Some(guard) = guards.iter().find(|guard| guard.name == name) {
        return Ok(guard);
    }
    let names: Vec<&str> = guards.iter().map(|guard| guard.name.as_str()).collect();
    if names.is_empty() {
        bail!("this factory declares no guard: add {name} with Factory::guard first");
    }
    bail!(
        "this factory declares no guard named {name}, only {}",
        names.join(", ")
    )
}

fn refuse_one_that_is_there(file: &Path) -> anyhow::Result<()> {
    if file.symlink_metadata().is_ok() {
        bail!(
            "{} is already there and is left as it is: name a new file with --{CASE}",
            file.display()
        );
    }
    Ok(())
}
