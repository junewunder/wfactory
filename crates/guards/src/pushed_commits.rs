mod judged;
mod line;
mod words;

use globset::{Glob, GlobSet, GlobSetBuilder};
use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, WhatRan,
};

use self::judged::{Custom, judged};
use self::words::Rewriting;
use crate::forced_push::judged::is_here;

pub trait OwnHistory {
    const REWRITTEN_BRANCHES: &'static [&'static str];
    const SQUASHES: bool;
}

pub struct NothingNamed;

impl OwnHistory for NothingNamed {
    const REWRITTEN_BRANCHES: &'static [&'static str] = &[];
    const SQUASHES: bool = false;
}

pub fn guard() -> Guard {
    guard_for::<NothingNamed>()
}

pub fn guard_for<O: OwnHistory>() -> Guard {
    let globs_that_cannot_be_read = O::REWRITTEN_BRANCHES
        .iter()
        .filter(|glob| Glob::new(glob).is_err())
        .map(|glob| Example::runs(glob));
    Guard {
        name: String::from("pushed-commits"),
        stops: Pattern::Where(may_rewrite),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This would rewrite commits that are already on the remote, and pushing the result would need force.",
            ),
            instead: String::from(
                "Leave the pushed commits as they are: put the change in a new commit, and bring in another branch with a merge.",
            ),
        },
        examples: Examples {
            stopped: [
                "git commit --amend --no-edit",
                "git add . && git commit -a --amend -m 'Fix it'",
                "git rebase origin/main",
                "git rebase -i HEAD~3",
                "git pull --rebase",
                "git pull -r origin main",
                "git reset --soft HEAD~2",
                "git reset HEAD^",
                "cd a && git -C b reset --hard origin/main",
                "bash -c 'git rebase main'",
            ]
            .map(Example::runs)
            .into_iter()
            .chain(globs_that_cannot_be_read)
            .collect(),
            let_through: [
                "git commit -m 'Fix it'",
                "git commit -m --amend",
                "git commit --fixup HEAD",
                "git commit --amend --dry-run",
                "git rebase --continue",
                "git rebase --abort",
                "git rebase --skip",
                "git pull --no-rebase",
                "git reset file",
                "git reset HEAD file",
                "git reset --hard",
                "git reset --hard HEAD",
                "echo git rebase main",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(refuses_what_a_remote_has::<O>),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Tells(WhatRan {
            happened: String::from(
                "This may have replaced commits that are already on the remote, or taken them off the branch.",
            ),
            undo: String::from(
                "git reflog lists the commit the branch was at before. If git branch -r --contains ID names a branch for it, go back to it before you push: with git reset ID after an amend or a soft or mixed reset, which leaves the files as they are, and with git reset --keep ID after a rebase or a hard reset.",
            ),
            next_time: String::from(
                "Leave pushed commits as they are: put the change in a new commit, and bring in another branch with a merge.",
            ),
        })),
        at_git: None,
    }
}

fn may_rewrite(asked: &Asked<'_>) -> bool {
    let is_about_to_run = asked.time_left().is_some();
    asked
        .ran()
        .iter()
        .filter(|ran| ran.program == "git")
        .filter_map(|ran| Rewriting::of(&ran.args))
        .any(|rewriting| is_about_to_run || rewriting.is_told_by_its_words())
}

fn refuses_what_a_remote_has<O: OwnHistory>(
    asked: &Asked<'_>,
    _: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    let custom = Custom {
        rewritten: globs(O::REWRITTEN_BRANCHES)?,
        squashes: O::SQUASHES,
    };
    let calls = asked.ran_in_folders();
    let here: Vec<_> = calls.iter().filter(|found| is_here(found)).collect();
    let advice = judged(&here, calls.len(), &asked.event().folder, &custom)?;
    Ok(advice.map(|advice| Found {
        answer: Answer::Refuse,
        advice,
    }))
}

fn globs(named: &[&str]) -> Result<GlobSet, globset::Error> {
    let mut globs = GlobSetBuilder::new();
    for glob in named {
        globs.add(Glob::new(glob)?);
    }
    globs.build()
}

#[cfg(test)]
mod tests;
