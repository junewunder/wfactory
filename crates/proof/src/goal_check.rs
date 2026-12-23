use std::ffi::OsString;
use std::fmt::{self, Display, Formatter};
use std::io::Write;
use std::path::Path;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command, value_parser};

use crate::borrowed::Tree;
use crate::command::{Finished, HeldSignals, Show, finished};
use crate::git;
use crate::new_tests::is_in_a_tests_folder;

const BASE: &str = "base";
const COMMAND: &str = "command";

const PASSED: u8 = 0;
const NO_VERDICT: u8 = 75;
const CANNOT_BE_RUN: u8 = 126;
const NOT_FOUND: u8 = 127;

const JUDGES: u8 = 0;
const DOES_NOT_JUDGE: u8 = 1;

pub struct GoalCheck<'a> {
    pub base: &'a str,
    pub command: &'a [OsString],
    pub show: Show,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    OnTheCandidate,
    WithoutTheChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    Judged { status_without: u8 },
    FailsOnTheCandidate { status: u8 },
    PassesWithoutTheChange,
    CouldNotTell { side: Side, status: u8 },
}

enum Outcome {
    Passed,
    Failed(u8),
    NoVerdict(u8),
}

impl Outcome {
    fn of(status: u8) -> Outcome {
        match status {
            PASSED => Outcome::Passed,
            NO_VERDICT | CANNOT_BE_RUN | NOT_FOUND => Outcome::NoVerdict(status),
            _ => Outcome::Failed(status),
        }
    }
}

impl Goal {
    pub fn verdict(self) -> u8 {
        match self {
            Goal::Judged { .. } => JUDGES,
            Goal::FailsOnTheCandidate { .. } | Goal::PassesWithoutTheChange => DOES_NOT_JUDGE,
            Goal::CouldNotTell { .. } => NO_VERDICT,
        }
    }
}

impl Display for Side {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Side::OnTheCandidate => "on the candidate",
            Side::WithoutTheChange => "without the change",
        })
    }
}

impl Display for Goal {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Goal::Judged { status_without } => write!(
                f,
                "the command judges the goal: it passes on the candidate and fails without the change (exit {status_without})"
            ),
            Goal::FailsOnTheCandidate { status } => {
                write!(f, "the command fails on the candidate (exit {status})")
            }
            Goal::PassesWithoutTheChange => f.write_str(
                "the command passes without the change, so it cannot tell the work from no work",
            ),
            Goal::CouldNotTell { side, status } => write!(
                f,
                "could not tell: {side} the command exited with {status}, which says it did not run or gave no verdict"
            ),
        }
    }
}

pub fn command() -> Command {
    Command::new("goal-check")
        .about("Tell whether a command passes on the candidate and fails without its change; costs up to two runs of the command")
        .long_about("Tell whether a command judges what the candidate set out to do: it passes on the checked-out candidate and fails without the candidate's change. The tree must be clean, and is put back after each run as with-base does.\n\nThe command runs on the candidate first. If it passes, it runs again with every path the candidate changed outside folders named tests as at the base. That takes tests inside source files back too, so a command that runs only those passes without the change: name a test in a tests folder instead. The second run is left out when the candidate changed nothing outside tests folders, since it would be the first again.\n\nThe answer is one sentence on standard output; the command's standard output is shown on standard error. An exit of 75, 126 or 127 from the command says that it did not run or gave no verdict, and never counts as a failure.\n\nExits with 0 when the command judges the goal, 1 when it fails on the candidate or passes without the change, and 75 when it could not tell, also for the reasons with-base gives no answer.")
        .arg(
            Arg::new(BASE)
                .long(BASE)
                .value_name("REV")
                .required(true)
                .help("The revision the candidate's changes are counted from, such as its merge base with main"),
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
    let base = matches
        .get_one::<String>(BASE)
        .context("goal-check needs --base")?;
    let command: Vec<OsString> = matches
        .get_many::<OsString>(COMMAND)
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let dir = std::env::current_dir().context("cannot read the current directory")?;
    let goal = goal_check(
        &dir,
        &GoalCheck {
            base,
            command: &command,
            show: |output| std::io::stderr().write_all(output),
        },
    )?;
    writeln!(std::io::stdout(), "{goal}").context("cannot print what was found")?;
    Ok(goal.verdict())
}

pub fn goal_check(dir: &Path, asked: &GoalCheck<'_>) -> anyhow::Result<Goal> {
    let base = git::commit(dir, asked.base)?;
    let tree = Tree::clean(dir)?;
    let candidate = tree.candidate().to_owned();
    let span = tracing::info_span!("proof.goal_check", base, candidate);
    let _entered = span.enter();
    let goal = judged(dir, &base, tree, asked)?;
    tracing::debug!(name: "proof.goal_check.end", goal = ?goal, verdict = goal.verdict(), "proof.goal_check.end");
    Ok(goal)
}

fn judged(dir: &Path, base: &str, tree: Tree, asked: &GoalCheck<'_>) -> anyhow::Result<Goal> {
    let top = tree.top().to_owned();
    let taken_back: Vec<OsString> = git::changes(&top, base, &[])?
        .into_iter()
        .filter(|change| !is_in_a_tests_folder(&change.path))
        .map(|change| change.path.into_os_string())
        .collect();
    let borrowed = tree.borrows(&top, base, &taken_back)?;
    let mut signals = HeldSignals::hold()?;
    let status = |ran: &Finished| ran.status;

    let with = borrowed.put_back_after(status, || {
        finished(dir, asked.command, &mut signals, asked.show)
    })?;
    match Outcome::of(with.status) {
        Outcome::Passed => {}
        Outcome::Failed(status) => return Ok(Goal::FailsOnTheCandidate { status }),
        Outcome::NoVerdict(status) => {
            return Ok(Goal::CouldNotTell {
                side: Side::OnTheCandidate,
                status,
            });
        }
    }
    if taken_back.is_empty() {
        return Ok(Goal::PassesWithoutTheChange);
    }

    let without = borrowed.put_back_after(status, || {
        borrowed.write(&top, base, &taken_back)?;
        finished(dir, asked.command, &mut signals, asked.show)
    })?;
    Ok(match Outcome::of(without.status) {
        Outcome::Passed => Goal::PassesWithoutTheChange,
        Outcome::Failed(status_without) => Goal::Judged { status_without },
        Outcome::NoVerdict(status) => Goal::CouldNotTell {
            side: Side::WithoutTheChange,
            status,
        },
    })
}
