#![deny(clippy::print_stdout, clippy::print_stderr)]

mod base_tests;
mod borrowed;
mod changed_lines;
mod command;
mod declared_modules;
mod file_versions;
mod git;
mod goal_check;
mod loose_lines;
mod loosened;
mod marks;
mod new_tests;
mod old_tests;
mod other_tests;
mod readers;
mod relay;
mod result_lines;
mod results;
mod rust_source;
mod rust_tests;
mod table;
mod test_changes;
mod test_files;
mod tests_run;
mod tests_seen;
mod with_base;

use clap::{ArgMatches, Command};

pub use base_tests::{BASE_TESTS, BaseTests, Report, base_tests};
pub use command::{HeldSignals, Ran, Show, run_to_its_end, run_with_input_to_its_end};
pub use git::{
    CheckedOut, POINTS_GIT_ELSEWHERE, commit_written_at, commit_written_in, git_folder_of,
    shared_git_folder,
};
pub use goal_check::{Goal, GoalCheck, Side, goal_check};
pub use loose_lines::{LineAt, LooseLine, LooseLines, Loosens};
pub use loosened::{Loosened, TestFileGone, TestsHeld, loosened};
pub use marks::{Mark, Stops};
pub use new_tests::{
    Added, EVERY_TEST, NEW_TESTS, NewTests, RUNS_AT_MOST, Reading, TestsAdded, Why, new_tests,
    readings_table, tests_added, verdict,
};
pub use old_tests::is_test_file;
pub use relay::relaying_output;
pub use rust_source::{builds_only_for_tests, differ_only_in_tests, logs_something_new};
pub use table::table_file_name;
pub use test_changes::{RemovedFile, TestChanges, test_changes};
pub use test_files::TestFiles;
pub use tests_run::{Seen, TestRun, tests_run};
pub use tests_seen::{
    FileSeen, Moved, SwitchedOff, TestAt, TestSeen, TestsCompared, may_hold_tests, tests_seen,
};
pub use with_base::{WithBase, with_base};

struct Verb {
    command: fn() -> Command,
    run: fn(&ArgMatches) -> anyhow::Result<u8>,
}

const VERBS: &[Verb] = &[
    Verb {
        command: with_base::command,
        run: with_base::run,
    },
    Verb {
        command: new_tests::command,
        run: new_tests::run,
    },
    Verb {
        command: base_tests::command,
        run: base_tests::run,
    },
    Verb {
        command: goal_check::command,
        run: goal_check::run,
    },
];

pub fn command() -> Command {
    Command::new("proof")
        .about("Ask what a candidate's result depends on, by running commands on altered copies of its files")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommands(VERBS.iter().map(|verb| (verb.command)()))
}

pub fn run(matches: &ArgMatches) -> anyhow::Result<u8> {
    let asked = matches.subcommand().and_then(|(name, matches)| {
        let verb = VERBS
            .iter()
            .find(|verb| (verb.command)().get_name() == name)?;
        Some((verb, matches))
    });
    match asked {
        Some((verb, matches)) => (verb.run)(matches),
        None => anyhow::bail!("proof needs a subcommand: see proof --help"),
    }
}
