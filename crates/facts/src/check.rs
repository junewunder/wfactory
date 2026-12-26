use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use lane::{CheckAnswer, CheckInTree, UnfinishedChecks};
use serde::{Deserialize, Serialize};
use wf::report::shell::{Ran, told_by_exit};

use crate::harness::Fingerprint;

const ENDED_BY_A_LIMIT: i32 = 124;
const ENDED_BY_A_SIGNAL: i32 = 128;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checks {
    pub run: u64,
    pub passed: u64,
    pub failed: u64,
    pub unknown: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamedChecks(Vec<Vec<String>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InShell {
    pub command: Vec<String>,
    pub folder: Option<PathBuf>,
    pub(crate) told: ToldByExit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ToldByExit {
    zero_means_it_passed: bool,
    other_means_it_failed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Tally {
    ended: Checks,
    pub(crate) still_running: UnfinishedChecks<Option<CheckAnswer>>,
}

fn base_name(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

impl NamedChecks {
    pub fn new(commands: impl IntoIterator<Item = Vec<String>>) -> NamedChecks {
        let commands: BTreeSet<Vec<String>> = commands
            .into_iter()
            .filter(|command| !command.is_empty())
            .collect();
        NamedChecks(commands.into_iter().collect())
    }

    pub fn name(&self, ran: &Ran) -> bool {
        self.0.iter().any(|command| {
            command.split_first().is_some_and(|(program, args)| {
                base_name(program) == ran.program && ran.args.starts_with(args)
            })
        })
    }

    pub fn run_by(&self, command: &str, folder: Option<&Path>) -> Vec<InShell> {
        told_by_exit(command, folder)
            .into_iter()
            .filter(|told| self.name(&told.ran))
            .map(|told| InShell {
                folder: told.folder,
                command: std::iter::once(told.ran.program)
                    .chain(told.ran.args)
                    .collect(),
                told: ToldByExit {
                    zero_means_it_passed: told.zero_means_it_passed,
                    other_means_it_failed: told.other_means_it_failed,
                },
            })
            .collect()
    }

    pub(crate) fn fingerprint(&self) -> Fingerprint {
        Fingerprint::over(self.0.iter().map(|command| lane::shell_join(command)))
    }
}

impl InShell {
    pub fn outcome(&self, exit: Option<i32>) -> Outcome {
        self.told.outcome(exit)
    }
}

impl ToldByExit {
    pub(crate) fn outcome(self, exit: Option<i32>) -> Outcome {
        match exit {
            Some(0) if self.zero_means_it_passed => Outcome::Passed,
            Some(code)
                if code != 0
                    && self.other_means_it_failed
                    && code != ENDED_BY_A_LIMIT
                    && code < ENDED_BY_A_SIGNAL
                    && !lane::COULD_NOT_RUN.contains(&code) =>
            {
                Outcome::Failed
            }
            _ => Outcome::Unknown,
        }
    }
}

impl Tally {
    pub(crate) fn ended(&mut self, outcome: Outcome) {
        self.ended.run += 1;
        *match outcome {
            Outcome::Passed => &mut self.ended.passed,
            Outcome::Failed => &mut self.ended.failed,
            Outcome::Unknown => &mut self.ended.unknown,
        } += 1;
    }

    pub(crate) fn asked(&mut self, of: CheckInTree, answer: Option<CheckAnswer>) {
        let outcome = match answer {
            Some(CheckAnswer::AlreadyPassed | CheckAnswer::NotStarted) => return,
            Some(CheckAnswer::Running) | None => {
                self.still_running.runs.insert(of, answer);
                return;
            }
            Some(CheckAnswer::Passed) => Outcome::Passed,
            Some(CheckAnswer::Failed) => Outcome::Failed,
            Some(CheckAnswer::NoVerdict) => Outcome::Unknown,
        };
        self.still_running.runs.remove(&of);
        self.ended(outcome);
    }

    pub(crate) fn checks(mut self) -> Checks {
        for _ in std::mem::take(&mut self.still_running.runs) {
            self.ended(Outcome::Unknown);
        }
        self.ended
    }
}
