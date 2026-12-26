use std::path::{Path, PathBuf};

use wf::report::shell::git::GitWords;
use wf::report::shell::{Ran, RanIn, everything_ran_in_the_past_with_folders_as_named};

use crate::search::told_with_their_branches;

const GIT: &str = "git";
const GH: &str = "gh";
const DETACHED: [&str; 2] = ["HEAD", "detached HEAD"];
const SWITCH: &str = "switch";
const CHECKOUT: &str = "checkout";
const TELL_OF_A_COMMIT: [&str; 3] = ["commit", "cherry-pick", "revert"];
const TAKES_FILES: [&str; 5] = ["--", "-p", "--patch", "--ours", "--theirs"];
const TELLS_OF_FILES_TAKEN: &str = "Updated ";
const TELL_OF_A_BRANCH: [&str; 5] = [
    "Switched to branch '",
    "Switched to a new branch '",
    "Switched to and reset branch '",
    "Reset branch '",
    "Already on '",
];
const OPENS_WITH_GH: [&[&str]; 2] = [&["pr", "create"], &["pr", "new"]];
const SWITCHES_WITH_GH: [&[&str]; 2] = [&["pr", "checkout"], &["pr", "co"]];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Does {
    Commits,
    SwitchesBranch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Act {
    pub(super) does: Does,
    pub(super) folder: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Left {
    WhereItWas,
    On(String),
    OnAnUnknownBranch,
}

pub(super) fn branch_named(name: &str) -> Option<String> {
    (!name.is_empty() && !DETACHED.contains(&name)).then(|| name.to_owned())
}

pub(super) fn what_ran(command: &str, folder: &Path) -> Vec<RanIn> {
    let may_act = TELL_OF_A_COMMIT
        .iter()
        .chain(&[SWITCH, CHECKOUT])
        .any(|word| command.contains(word))
        || (command.contains(GH) && command.contains("pr"));
    if !may_act {
        return Vec::new();
    }
    everything_ran_in_the_past_with_folders_as_named(command, folder)
}

fn runs_with_gh(ran: &Ran, one_of: &[&[&str]]) -> bool {
    ran.program == GH
        && one_of
            .iter()
            .any(|words| ran.args.windows(words.len()).any(|args| args == *words))
}

pub(super) fn opens_a_pull_request(ran: &Ran) -> bool {
    runs_with_gh(ran, &OPENS_WITH_GH)
}

pub(super) fn switches_branch(ran: &Ran) -> bool {
    if ran.program != GIT {
        return runs_with_gh(ran, &SWITCHES_WITH_GH);
    }
    let words = GitWords::of(&ran.args);
    let takes_files = || {
        let mut args = words.args.iter();
        args.any(|arg| TAKES_FILES.contains(&arg.as_str()))
    };
    words.name == SWITCH || (words.name == CHECKOUT && !words.args.is_empty() && !takes_files())
}

fn is_known(folder: &Path) -> bool {
    !folder.to_string_lossy().contains(['$', '`'])
}

pub(super) fn folder_of(found: &RanIn) -> Option<PathBuf> {
    let folder = found.folder.as_deref()?;
    let folder = match found.ran.program.as_str() {
        GIT => GitWords::of(&found.ran.args).folder_acted_in(folder),
        _ => folder.to_path_buf(),
    };
    is_known(&folder).then_some(folder)
}

pub(super) fn acts_in(ran: &[RanIn]) -> Vec<Act> {
    ran.iter()
        .filter_map(|found| {
            let commits = || {
                found.ran.program == GIT
                    && TELL_OF_A_COMMIT.contains(&GitWords::of(&found.ran.args).name)
            };
            let does = if switches_branch(&found.ran) {
                Does::SwitchesBranch
            } else if commits() {
                Does::Commits
            } else {
                return None;
            };
            Some(Act {
                does,
                folder: folder_of(found),
            })
        })
        .collect()
}

fn branch_switched_to(said: &str) -> Option<&str> {
    said.lines().rev().find_map(|line| {
        let line = line.trim();
        let after = |told: &&str| line.strip_prefix(*told);
        let named = TELL_OF_A_BRANCH.iter().find_map(after)?;
        named.split_once('\'').map(|(branch, _)| branch)
    })
}

pub(super) fn left_by(acts: &[Does], said: &str) -> Left {
    let on = |name: &str| branch_named(name).map_or(Left::OnAnUnknownBranch, Left::On);
    let committed = || {
        let last = told_with_their_branches(said).last();
        last.map(|(branch, _)| on(branch))
    };
    let switched = || {
        if !acts.contains(&Does::SwitchesBranch) {
            return None;
        }
        let took_files = || {
            let mut lines = said.lines();
            lines.any(|line| line.trim().starts_with(TELLS_OF_FILES_TAKEN))
        };
        match branch_switched_to(said) {
            Some(branch) => Some(on(branch)),
            None => (!took_files()).then_some(Left::OnAnUnknownBranch),
        }
    };
    match acts.last() {
        Some(Does::SwitchesBranch) => switched().or_else(committed),
        Some(Does::Commits) => committed().or_else(switched),
        None => None,
    }
    .unwrap_or(Left::WhereItWas)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Does, Left, acts_in, left_by, what_ran};

    #[test]
    fn a_commit_and_a_switch_are_found_in_the_folder_they_ran_in() {
        let there = |folder: &str| Some(PathBuf::from(folder));
        for (command, does, folder) in [
            ("git commit -m x", Does::Commits, there("/w/r")),
            (
                "cd /w/other && git commit -m x",
                Does::Commits,
                there("/w/other"),
            ),
            (
                "git -C /w/other commit -m x",
                Does::Commits,
                there("/w/other"),
            ),
            ("cd \"$THERE\" && git commit -m x", Does::Commits, None),
            ("git switch -c mine", Does::SwitchesBranch, there("/w/r")),
            ("git checkout mine", Does::SwitchesBranch, there("/w/r")),
            ("gh pr checkout 7", Does::SwitchesBranch, there("/w/r")),
        ] {
            let acts = acts_in(&what_ran(command, Path::new("/w/r")));
            let acts: Vec<_> = acts.into_iter().map(|act| (act.does, act.folder)).collect();
            assert_eq!(acts, [(does, folder)], "{command}");
        }
        for command in [
            "git checkout -- commit.txt",
            "echo 'git commit'",
            "git status",
        ] {
            assert_eq!(
                acts_in(&what_ran(command, Path::new("/w/r"))),
                [],
                "{command}"
            );
        }
    }

    #[test]
    fn the_branch_after_a_command_is_the_one_git_tells_of_and_unknown_after_a_silent_switch() {
        let on = |branch: &str| Left::On(branch.to_owned());
        let (commits, switches) = (Does::Commits, Does::SwitchesBranch);
        for (acts, said, left) in [
            (
                &[switches][..],
                "Switched to a new branch 'mine'",
                on("mine"),
            ),
            (&[switches], "", Left::OnAnUnknownBranch),
            (
                &[switches],
                "Updated 1 path from the index",
                Left::WhereItWas,
            ),
            (&[commits], "[mine 1a2b3c4] x", on("mine")),
            (
                &[commits],
                "[detached HEAD 1a2b3c4] x",
                Left::OnAnUnknownBranch,
            ),
            (&[commits], "", Left::WhereItWas),
            (
                &[commits, switches],
                "Switched to branch 'main'\n[mine 1a2b3c4] x",
                on("main"),
            ),
            (&[], "[mine 1a2b3c4] x", Left::WhereItWas),
        ] {
            assert_eq!(left_by(acts, said), left, "{acts:?} {said}");
        }
    }
}
