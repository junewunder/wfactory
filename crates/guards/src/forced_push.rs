mod at_git;
pub(crate) mod clone;
pub(crate) mod fetched;
pub(crate) mod judged;
pub(crate) mod words;

use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, AtGit, Example, Examples, Found, Guard, LooksAgain,
    LooksAtGit, Pattern, WhatRan,
};

use self::judged::{Refuses, is_set_to_force, judged, readings};
use self::words::PushWords;

pub fn guard() -> Guard {
    guard_that(
        "This forced push could drop commits that someone else pushed.",
        "This push may have overwritten or deleted a branch, and with it commits that someone else pushed.",
        refuses_what_could_drop_commits,
        |in_git| at_git::judged(in_git, Refuses::WhatCouldDropCommits),
    )
}

pub fn every_forced_push() -> Guard {
    guard_that(
        "This repository allows no forced push.",
        "This push may have overwritten or deleted a branch, and this repository allows no forced push.",
        refuses_every_forced_push,
        |in_git| at_git::judged(in_git, Refuses::EveryForcedPush),
    )
}

fn guard_that(reason: &str, happened: &str, looks_again: LooksAgain, at_git: LooksAtGit) -> Guard {
    Guard {
        name: String::from("forced-push"),
        stops: Pattern::Where(may_overwrite_or_delete),
        answer: Answer::Refuse,
        advice: Advice {
            reason: reason.to_owned(),
            instead: String::from("Fetch the branch, merge what it brings and push without force."),
        },
        examples: Examples {
            stopped: [
                "git push --force",
                "git push -fu origin main",
                "git push origin +HEAD:main",
                "git push --mirror backup",
                "git push --force-with-lease",
                "git push --force-with-lease=topic:1f2e3d origin topic",
                "git push origin :main",
                "git push --delete origin main",
                "cd a && git -C b push -f",
                "bash -c 'git push -f'",
                "git -c remote.origin.push=+refs/heads/a push",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git push",
                "git push -u origin topic",
                "git push -o ci.skip",
                "git push -o --force origin topic",
                "git push -nf origin topic",
                "git push --force --no-force",
                "git push origin HEAD:topic",
                "git fetch -f origin",
                "git commit -m 'git push --force'",
                "echo git push -f",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(looks_again),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Tells(WhatRan {
            happened: happened.to_owned(),
            undo: String::from(
                "git reflog show origin/BRANCH may still list the commit the branch was at. Tell the person what was overwritten or deleted, and push that commit back only if they agree.",
            ),
            next_time: String::from(
                "Fetch the branch, merge what it brings and push without force.",
            ),
        })),
        at_git: Some(AtGit {
            looks: at_git,
            refuses_a_person: false,
        }),
    }
}

fn may_overwrite_or_delete(asked: &Asked<'_>) -> bool {
    let by_its_words = asked
        .ran()
        .iter()
        .filter(|ran| ran.program == "git")
        .flat_map(readings)
        .any(|words: PushWords| words.may_overwrite_or_delete());
    let is_about_to_run = asked.time_left().is_some();
    by_its_words || (is_about_to_run && asked.ran_in_folders().iter().any(is_set_to_force))
}

fn refuses_what_could_drop_commits(
    asked: &Asked<'_>,
    _: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    looks(asked, Refuses::WhatCouldDropCommits)
}

fn refuses_every_forced_push(asked: &Asked<'_>, _: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    looks(asked, Refuses::EveryForcedPush)
}

fn looks(asked: &Asked<'_>, refuses: Refuses) -> anyhow::Result<Option<Found>> {
    judged(&asked.ran_in_folders(), &asked.event().folder, refuses)
}

#[cfg(test)]
mod tests;
