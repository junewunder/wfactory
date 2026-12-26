mod finds_itself;
mod listing;
mod watched_job;

use std::path::{Path, PathBuf};

use os::System;
use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, WhatRan,
};
use wf::report::shell::{Loop, Place};

use self::finds_itself::{FindsItself, finds_itself};
use self::watched_job::{JobsHere, may_name_a_job, watched};
use crate::killing::shell_of_the_session;

const SHELL_OF_ANOTHER_MACHINE: &str = "bash";

pub fn guard() -> Guard {
    Guard {
        name: String::from("waiting"),
        stops: Pattern::Where(may_wait_wrongly),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This loop finds its own shell in place of what it waits for, or watches a job of wf's by hand.",
            ),
            instead: String::from(
                "Leave the shell out with pgrep -A, or wait for the job with the job tool, run_check or job wait.",
            ),
        },
        examples: Examples {
            stopped: [
                "until ! pgrep -f \"run.sh\" >/dev/null; do sleep 5; done",
                "while pgrep -f run.sh; do sleep 5; done",
                "while pgrep -f run.sh | grep -q .; do sleep 5; done",
                "until [ -z \"$(pgrep -f run.sh)\" ]; do sleep 5; done",
                "while [[ $(pgrep -fc run.sh) -gt 0 ]]; do sleep 5; done",
                "until ! ps aux | grep run.sh | grep -v grep; do sleep 5; done",
                "ssh host 'until ! pgrep -f run.sh; do sleep 5; done'",
                "until grep -q finished .wf/jobs/12.out; do sleep 5; done",
                "while true; do tail -3 .wf/jobs/12.out; sleep 30; done",
                "while systemctl --user is-active -q wf-0a1b2c3d-12; do sleep 5; done",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "until ! pgrep -A -f run.sh >/dev/null; do sleep 5; done",
                "until ! pgrep -x run; do sleep 5; done",
                "until ! pgrep -f '[r]un.sh'; do sleep 5; done",
                "until pgrep -f run.sh; do sleep 1; done",
                "until ! ps aux | grep '[r]un.sh'; do sleep 5; done",
                "until ! pgrep -f run.sh || [ -e finished ]; do sleep 5; done",
                "while pgrep -f run.sh; do sleep 5; [ -e finished ] && break; done",
                "timeout 60 bash -c 'while pgrep -f run.sh; do sleep 5; done'",
                "until curl -s localhost:8080; do sleep 1; done",
                "until curl -s localhost:8080; do tail -1 .wf/jobs/12.out; sleep 1; done",
                "until grep -q finished build.out; do sleep 5; done",
                "while read -r line; do echo \"$line\"; done < .wf/jobs/12.out",
                "grep -q finished .wf/jobs/12.out",
                "git commit -m 'until ! pgrep -f run.sh; do sleep 5; done'",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(names_the_wait_that_works),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(says_how_to_wait)),
        at_git: None,
    }
}

fn may_wait_wrongly(asked: &Asked<'_>) -> bool {
    asked
        .loops()
        .iter()
        .any(|found| of_its_own_shell(found).is_some() || may_name_a_job(found))
}

fn names_the_wait_that_works(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    let loops = asked.loops();
    let mut advice: Vec<Advice> = loops
        .iter()
        .find_map(of_its_own_shell)
        .map(|found| found.advice())
        .into_iter()
        .collect();
    if loops.iter().any(may_name_a_job) {
        let jobs = watched(&loops, &JobsHere::in_state(hand.state_dir()));
        if !jobs.is_empty() {
            let factory = wf::executable()?.to_string_lossy().into_owned();
            advice.push(watched_job::advice(&jobs, &factory));
        }
    }
    let (reasons, instead): (Vec<String>, Vec<String>) = advice
        .into_iter()
        .map(|Advice { reason, instead }| (reason, instead))
        .unzip();
    Ok((!reasons.is_empty()).then(|| Found {
        answer: Answer::Refuse,
        advice: Advice {
            reason: reasons.join("\n"),
            instead: instead.join("\n"),
        },
    }))
}

fn says_how_to_wait(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<WhatRan>> {
    let found = names_the_wait_that_works(asked, hand)?;
    Ok(found.map(|Found { advice, .. }| WhatRan {
        happened: advice.reason,
        undo: String::from("If the loop still runs, stop it by its process id."),
        next_time: advice.instead,
    }))
}

fn of_its_own_shell(found: &Loop) -> Option<FindsItself> {
    match found.place {
        Place::ThisMachine => finds_itself(found, &shell_of_the_session(), System::HERE),
        _ => finds_itself(found, SHELL_OF_ANOTHER_MACHINE, System::Linux),
    }
}

fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests;
