mod job_line;
mod known;

use std::path::Path;

use jobs::bytes_in_words;
use os::{EarlierPeak, NoManager};
use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, WhatRan,
};
use wf::report::shell::Ran;

use self::job_line::{behind_the_job_line, is_a_job_line, sends_to_the_background};
use self::known::{Known, Weighed, may_weigh_something, weighed};
use crate::killing::shell_of_the_session;

pub const NAME: &str = "heavy";
pub const HEAVY_ABOVE_ONE_IN: u64 = 8;

const ENDS_THE_OPTIONS: &str = "--";
const TAKE_THE_NEXT_WORD: &[&str] = &[
    "-C",
    "-f",
    "-Z",
    "--color",
    "--config",
    "--directory",
    "--manifest-path",
    "--prefix",
];

pub trait Heavy {
    const COMMANDS: &'static [&'static str];
}

pub struct NoneListed;

impl Heavy for NoneListed {
    const COMMANDS: &'static [&'static str] = &[];
}

pub fn guard<H: Heavy>() -> Guard {
    let listed = H::COMMANDS.iter().copied().map(Example::runs);
    Guard {
        name: String::from(NAME),
        stops: Pattern::Where(may_be_heavy),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This command takes much of the machine's memory, and in the shell it does not wait for room.",
            ),
            instead: String::from("Run the same command behind job run --."),
        },
        examples: Examples {
            stopped: [
                "make sim",
                "cd a && cargo build --release 2>&1 | tail -3",
                "timeout 600 cargo test",
                "bash -c 'cargo test'",
            ]
            .map(Example::runs)
            .into_iter()
            .chain(listed)
            .collect(),
            let_through: [
                "ls -la",
                "cargo --version",
                "cargo build --help",
                "cargo test -h | head",
                "wf job run -- cargo build --release",
                "wf --state-dir .wf job start --wait 8h -- make sim",
                "ssh host cargo build",
                "echo cargo build",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(weighs_it_by_earlier_runs::<H>),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(says_that_it_did_not_wait::<H>)),
        at_git: None,
    }
}

fn may_be_heavy(asked: &Asked<'_>) -> bool {
    asked
        .ran_in_folders()
        .iter()
        .any(|found| may_weigh_something(&found.ran))
}

fn is_listed(ran: &Ran, commands: &[&str]) -> bool {
    commands.iter().any(|command| {
        let mut wanted = command.split_whitespace();
        let mut given = ran.args.iter().map(String::as_str);
        wanted.next() == Some(ran.program.as_str())
            && wanted.all(|word| next_operand(&mut given) == Some(word))
    })
}

fn next_operand<'a>(given: &mut impl Iterator<Item = &'a str>) -> Option<&'a str> {
    while let Some(word) = given.next() {
        if word == ENDS_THE_OPTIONS {
            return None;
        }
        if TAKE_THE_NEXT_WORD.contains(&word) {
            given.next();
        } else if !word.starts_with(['-', '+']) {
            return Some(word);
        }
    }
    None
}

fn weighs_it_by_earlier_runs<H: Heavy>(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    let ran: Vec<Ran> = asked
        .ran_in_folders()
        .into_iter()
        .map(|found| found.ran)
        .collect();
    if runs_in_a_job(asked) {
        return Ok(None);
    }
    let runner = jobs::job_runner();
    let memory = runner
        .as_ref()
        .ok()
        .and_then(|runner| runner.memory_total().known());
    let known = Known::in_state(hand.state_dir(), memory)?;
    let heavy = weighed(&ran, H::COMMANDS, &known)?;
    let Some(first) = heavy.first() else {
        return Ok(None);
    };
    let cannot_start = match &runner {
        Err(error) => Some(error.to_string()),
        Ok(runner) if runner.runner_name() == os::SERVICE_MANAGER => {
            runner.manager_answers().err().map(|none| match none {
                NoManager::Missing { why } => why,
                NoManager::Refused(unreachable) | NoManager::NoAnswer(unreachable) => {
                    unreachable.why
                }
            })
        }
        Ok(_) => None,
    };
    Ok(Some(match cannot_start {
        Some(why) => Found {
            answer: Answer::Warn,
            advice: Advice {
                reason: reason(first),
                instead: format!(
                    "wf cannot start a job on this machine ({}), so run nothing else that is heavy beside it.",
                    why.trim()
                ),
            },
        },
        None => Found {
            answer: Answer::Refuse,
            advice: Advice {
                reason: reason(first),
                instead: instead(asked, &ran, &heavy, hand.state_dir())?,
            },
        },
    }))
}

fn says_that_it_did_not_wait<H: Heavy>(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    let found = weighs_it_by_earlier_runs::<H>(asked, hand)?;
    Ok(found.map(|Found { advice, .. }| WhatRan {
        happened: advice.reason,
        undo: String::from(
            "If it still runs, stop it and start it again as next time. If it has ended, there is nothing to undo.",
        ),
        next_time: advice.instead,
    }))
}

fn runs_in_a_job(asked: &Asked<'_>) -> bool {
    let app = asked.event().app.session_process();
    [Some(std::process::id()), app.map(|process| process.pid)]
        .into_iter()
        .flatten()
        .any(|process| jobs::job_of_process_under_any_runner(process).is_some())
}

fn as_typed(ran: &Ran) -> String {
    let words: Vec<String> = [&ran.program]
        .into_iter()
        .chain(&ran.args)
        .cloned()
        .collect();
    lane::shell_join(&words)
}

fn reason(heavy: &Weighed<'_>) -> String {
    let why = match heavy.reached {
        Some(EarlierPeak {
            bytes,
            counts_files: false,
        }) => format!(
            "it held {} in an earlier run, more than 1/{HEAVY_ABOVE_ONE_IN} of this machine's memory",
            bytes_in_words(bytes)
        ),
        Some(EarlierPeak {
            bytes,
            counts_files: true,
        }) => format!(
            "it reached {} in an earlier run, counting the files it read, more than 1/{HEAVY_ABOVE_ONE_IN} of this machine's memory",
            bytes_in_words(bytes)
        ),
        None => format!(
            "the factory lists it as heavy. A pipe can hide a failure. One successful run as a job without the pipe lets this command pass if it uses less than 1/{HEAVY_ABOVE_ONE_IN} of this machine's memory"
        ),
    };
    format!(
        "`{}` does not wait for room in the shell, where several such commands at once take the machine's memory: {why}.",
        as_typed(heavy.ran)
    )
}

fn instead(
    asked: &Asked<'_>,
    ran: &[Ran],
    heavy: &[Weighed<'_>],
    state_dir: &Path,
) -> anyhow::Result<String> {
    let line = lane::shell_join(&[
        wf::executable()?.to_string_lossy().into_owned(),
        String::from("--state-dir"),
        std::path::absolute(state_dir)?
            .to_string_lossy()
            .into_owned(),
        String::from("job"),
        String::from("run"),
        String::from(ENDS_THE_OPTIONS),
    ]);
    let before_each = heavy
        .iter()
        .map(|heavy| format!("`{}`", as_typed(heavy.ran)))
        .collect::<Vec<_>>()
        .join(" and before ");
    if ran.iter().any(is_a_job_line) {
        return Ok(format!("Put the job line before {before_each} too: {line}"));
    }
    let command = asked.command().unwrap_or_default();
    let heavy: Vec<&Ran> = heavy.iter().map(|heavy| heavy.ran).collect();
    let may_outlive_its_script = asked.goes_into_a_script()
        && asked
            .command_and_scripts()
            .is_some_and(|text| sends_to_the_background(&text));
    let offered = behind_the_job_line(&line, command, &heavy, &shell_of_the_session())
        .filter(|_| !may_outlive_its_script);
    let how = match offered {
        Some(offered) => format!(
            "Run this, which waits for room and then runs the same command in the same folder:\n{offered}"
        ),
        None => format!(
            "Part of this call may go on in the background after the heavy part ends, so keep the call as it is and put the job line before {before_each}: {line}"
        ),
    };
    Ok(format!(
        "{how}\nThe job gets this shell's PATH and HOME but not variables set earlier: set any it needs inside the command."
    ))
}

#[cfg(test)]
mod tests;
