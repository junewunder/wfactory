use std::path::PathBuf;

use wf::first_look::WorkTree;
use wf::report::shell::git::{Act, Does, is_read_only, what_git_would_do};
use wf::report::shell::{Ran, RanIn};

use crate::git_words::subcommand;

const GIT: &str = "git";
const ACTS_ON_THE_BRANCH: [&str; 9] = [
    "commit",
    "merge",
    "rebase",
    "reset",
    "push",
    "pull",
    "cherry-pick",
    "revert",
    "am",
];
const CHANGES_NOTHING: [&str; 2] = ["--dry-run", "--help"];
const SWITCHES: [&str; 2] = ["switch", "checkout"];
const IN_ANOTHER_FOLDER: &str = "-C";
const WITH_A_SETTING: &str = "-c";
const NAMES_ITS_OWN_TREE: [&str; 2] = ["--git-dir", "--work-tree"];

pub struct Acting<'a> {
    pub does: &'a str,
    pub tree: WorkTree,
    before: &'a [RanIn],
}

pub fn acts_on_the_branch(ran: &Ran) -> Option<&str> {
    let (name, args) = subcommand(&ran.args).filter(|_| ran.program == GIT)?;
    let changes_nothing = args
        .iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| CHANGES_NOTHING.contains(&arg.as_str()));
    (ACTS_ON_THE_BRANCH.contains(&name) && !changes_nothing).then_some(name)
}

pub fn may_switch(ran: &[RanIn]) -> bool {
    ran.iter()
        .any(|RanIn { ran, .. }| ran.program == GIT && !is_read_only(&ran.args))
}

pub fn touches_git(ran: &[RanIn]) -> bool {
    ran.iter().any(|RanIn { ran, .. }| ran.program == GIT)
}

pub fn tree_of(call: &RanIn) -> Option<WorkTree> {
    let mut folder = call.folder.clone()?;
    if call.ran.program == GIT {
        let mut args = call.ran.args.iter();
        while let Some(arg) = args.next().filter(|arg| arg.starts_with('-')) {
            let name = arg.split('=').next().unwrap_or_default();
            if NAMES_ITS_OWN_TREE.contains(&name) {
                return None;
            }
            if arg == IN_ANOTHER_FOLDER {
                folder.push(PathBuf::from(args.next()?));
            } else if arg == WITH_A_SETTING {
                args.next();
            }
        }
    }
    folder.is_dir().then(|| WorkTree::around(&folder)).flatten()
}

pub fn acting(ran: &[RanIn]) -> Vec<Acting<'_>> {
    ran.iter()
        .enumerate()
        .filter_map(|(nth, call)| {
            Some(Acting {
                does: acts_on_the_branch(&call.ran)?,
                tree: tree_of(call)?,
                before: &ran[..nth],
            })
        })
        .collect()
}

impl Acting<'_> {
    pub fn follows_a_switch_of_the_same_call(&self) -> bool {
        self.before
            .iter()
            .filter(|call| tree_of(call).as_ref() == Some(&self.tree))
            .any(is_a_switch)
    }
}

fn is_a_switch(call: &RanIn) -> bool {
    let names_one = call.ran.program == GIT
        && subcommand(&call.ran.args).is_some_and(|(name, _)| SWITCHES.contains(&name));
    let Some(folder) = call.folder.as_deref().filter(|_| names_one) else {
        return false;
    };
    match what_git_would_do(&call.ran, folder).map(|git| git.map(|git| git.does)) {
        Ok(Some(Does::Acts(acts))) => acts.iter().any(|act| matches!(act, Act::Switches { .. })),
        Ok(Some(Does::OnlyReads)) => false,
        _ => true,
    }
}
