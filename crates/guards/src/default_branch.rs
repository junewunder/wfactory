mod judged;
mod moves;

use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, AtGit, Example, Examples, Found, Guard, Pattern, WhatRan,
};
use wf::report::shell::Ran;

use self::judged::{Rules, judged, judged_in_git, makes_a_commit};
use crate::generated::matcher;
use crate::git_words::subcommand;

pub const NAME: &str = "default-branch";
const PUSH: &str = "push";
const COMMIT_ON_A_BRANCH: &str = "Make a branch with git switch -c, which takes the uncommitted changes along, and commit there.";
const NO_PUSH: [&str; 4] = ["--dry-run", "-n", "--help", "-h"];

pub trait HeldBranches {
    const BESIDE_THE_DEFAULT: &'static [&'static str];
    const COMMITTED_DIRECTLY: &'static [&'static str];
}

pub struct OnlyTheDefault;

impl HeldBranches for OnlyTheDefault {
    const BESIDE_THE_DEFAULT: &'static [&'static str] = &[];
    const COMMITTED_DIRECTLY: &'static [&'static str] = &[];
}

pub fn guard() -> Guard {
    guard_for::<OnlyTheDefault>()
}

pub fn guard_for<H: HeldBranches>() -> Guard {
    let globs_that_cannot_be_read = H::BESIDE_THE_DEFAULT
        .iter()
        .chain(H::COMMITTED_DIRECTLY)
        .filter(|glob| matcher(glob).is_err())
        .map(|glob| Example::Runs(format!("the glob {glob}, which cannot be read")));
    Guard {
        name: NAME.to_owned(),
        stops: Pattern::Where(may_land_on_a_held_branch),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This project takes changes to its default branch only by pull request.",
            ),
            instead: String::from(COMMIT_ON_A_BRANCH),
        },
        examples: Examples {
            stopped: [
                "git commit -am x",
                "git add . && git commit -qm x",
                "git merge topic",
                "git cherry-pick topic",
                "git revert HEAD",
                "git push",
                "git push origin HEAD:main",
                "cd a && git -C b commit -m x",
                "bash -c 'git commit -m x'",
            ]
            .map(Example::runs)
            .into_iter()
            .chain(globs_that_cannot_be_read)
            .collect(),
            let_through: [
                "git status",
                "git switch -c fix",
                "git pull --ff-only",
                "git fetch origin main",
                "git merge --abort",
                "git merge --squash topic",
                "git cherry-pick -xn topic",
                "git revert --no-commit HEAD",
                "git commit --help",
                "git push --dry-run",
                "echo git commit",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(refuses_on_a_held_branch::<H>),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(says_what_it_may_have_changed::<H>)),
        at_git: Some(AtGit {
            looks: |in_git| Ok(judged_in_git(in_git, &Rules::of::<H>()?)?.map(refused)),
            refuses_a_person: false,
        }),
    }
}

fn may_land_on_a_held_branch(asked: &Asked<'_>) -> bool {
    asked.ran().iter().any(may_commit_or_push)
}

fn may_commit_or_push(ran: &Ran) -> bool {
    ran.program == "git"
        && subcommand(&ran.args).is_some_and(|(name, args)| {
            makes_a_commit(name, args)
                || (name == PUSH && !args.iter().any(|arg| NO_PUSH.contains(&arg.as_str())))
        })
}

fn refuses_on_a_held_branch<H: HeldBranches>(
    asked: &Asked<'_>,
    _: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    Ok(goes_to_a_held_branch::<H>(asked)?.map(refused))
}

fn refused(advice: Advice) -> Found {
    Found {
        answer: Answer::Refuse,
        advice,
    }
}

fn says_what_it_may_have_changed<H: HeldBranches>(
    asked: &Asked<'_>,
    _: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    let but_for = if H::COMMITTED_DIRECTLY.is_empty() {
        String::new()
    } else {
        format!(", except to {}", H::COMMITTED_DIRECTLY.join(", "))
    };
    Ok(goes_to_a_held_branch::<H>(asked)?.map(|_| WhatRan {
        happened: format!(
            "This may have committed or pushed to the default branch or one held like it, which this project changes only by pull request{but_for}."
        ),
        undo: String::from(
            "Keep a commit that is not pushed with `git branch NAME`, and then take it off this branch with `git reset --keep '@{upstream}'`. If it was pushed, leave it there and tell the person.",
        ),
        next_time: String::from(COMMIT_ON_A_BRANCH),
    }))
}

fn goes_to_a_held_branch<H: HeldBranches>(asked: &Asked<'_>) -> anyhow::Result<Option<Advice>> {
    judged(
        &asked.ran_in_folders(),
        &asked.event().folder,
        &asked.written_files(),
        &Rules::of::<H>()?,
    )
}

#[cfg(test)]
mod tests;
