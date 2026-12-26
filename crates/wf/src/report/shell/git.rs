mod acts;
mod hooks;
mod look;
mod only_reads;
mod push;
mod words;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub use hooks::{configures_the_hooks_path, sets_the_hooks_path_for_one_command, skips_the_hooks};
pub use push::{Force, Push, PushedRef, RefChange};
pub use words::GitWords;

use super::{Ran, in_the_checkout_around};
use look::{Listing, Look, Refused};

pub(super) const GIT: &str = "git";
const CLEAN: &str = "clean";

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GitCall {
    pub checkout: Option<Checkout>,
    pub does: Does,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Checkout {
    pub git_dir: PathBuf,
    pub work_tree: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Does {
    OnlyReads,
    Acts(Vec<Act>),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Act {
    Discards {
        files: Vec<PathBuf>,
    },
    RemovesUntracked {
        files: Vec<PathBuf>,
    },
    MovesBranch {
        branch: Option<String>,
        leaves: Vec<KnownCommit>,
    },
    Rewrites {
        commits: Vec<KnownCommit>,
    },
    Pushes(Push),
    DeletesRefs {
        refs: Vec<String>,
    },
    Stashes(Stash),
    Switches {
        to: String,
    },
    Stages {
        files: Vec<PathBuf>,
        already_staged: Vec<PathBuf>,
        untracked: Vec<PathBuf>,
    },
    Unstages {
        files: Vec<PathBuf>,
    },
    Commits {
        files: Vec<PathBuf>,
        only_as_staged: Vec<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct KnownCommit {
    pub id: String,
    pub on_a_remote: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stash {
    Puts {
        files: Vec<PathBuf>,
        still_staged: Vec<PathBuf>,
        come_back_staged: Vec<PathBuf>,
    },
    Applies {
        entry: Option<String>,
        restores_the_index: bool,
    },
    Pops {
        entry: Option<String>,
        restores_the_index: bool,
    },
    Drops {
        entry: Option<String>,
    },
    Clears,
}

type Acts = anyhow::Result<Option<Vec<Act>>>;

pub type AsksGit = fn(&mut Command) -> std::io::Result<Output>;

pub fn what_git_would_do(ran: &Ran, folder: &Path) -> anyhow::Result<Option<GitCall>> {
    what_git_would_do_asking(Command::output, ran, folder)
}

pub fn what_git_would_do_asking(
    asks: AsksGit,
    ran: &Ran,
    folder: &Path,
) -> anyhow::Result<Option<GitCall>> {
    if ran.program != GIT {
        return Ok(None);
    }
    let whole = call(asks, &ran.args, folder)?;
    if ran.args_as_sh_splits_them == ran.args {
        return Ok(Some(whole));
    }
    let split = call(asks, &ran.args_as_sh_splits_them, folder)?;
    Ok(Some(if split == whole {
        whole
    } else {
        GitCall {
            checkout: whole
                .checkout
                .filter(|checkout| split.checkout.as_ref() == Some(checkout)),
            does: Does::Unknown,
        }
    }))
}

pub fn is_read_only(args: &[String]) -> bool {
    let sets_nothing = !args
        .iter()
        .any(|arg| arg == "-c" || arg.starts_with("--config-env"));
    sets_nothing
        && before_the_subcommand(args)
            .and_then(|(_, words)| words.split_first())
            .is_some_and(|(name, args)| only_reads::only_reads(name, args))
}

pub(crate) fn only_looks(args: &[String]) -> bool {
    before_the_subcommand(args).is_some_and(|(_, words)| match words.split_first() {
        None => true,
        Some((name, args)) => {
            asks_for_help(name, args)
                || only_reads::only_reads(name, args)
                || acts::only_lists(name, args)
                || only_reads::only_prints_a_copy(name, args)
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cleaning {
    pub(crate) paths: Vec<String>,
    pub(crate) takes_ignored_files: bool,
    pub(crate) goes_into_folders: bool,
    pub(crate) is_forced: bool,
    pub(crate) spares: Vec<String>,
}

pub(crate) fn cleaning(args: &[String]) -> Option<Cleaning> {
    let (_, words) = before_the_subcommand(args)?;
    let (name, args) = words.split_first()?;
    (name == CLEAN).then(|| acts::cleaning(args))?
}

pub(crate) fn would_clean_from(
    place: &Path,
    args: &[String],
    folder: &Path,
    paths: &[String],
) -> anyhow::Result<bool> {
    let Some((for_git, [_, args @ ..])) = before_the_subcommand(args) else {
        return Ok(false);
    };
    let Some(look) = Look::in_a_work_tree(Command::output, folder, for_git)? else {
        return Ok(false);
    };
    let Some(top) = &look.checkout.work_tree else {
        return Ok(false);
    };
    let Listing { whole, cut_short } = acts::would_clean_whole(&look, args, paths)?;
    let is_named = whole
        .iter()
        .map(|path| top.join(path))
        .any(|path| path.starts_with(place) || place.starts_with(path));
    match cut_short {
        Some(refused) if !is_named && refused.may_have_left_out(top, place) => Err(refused.into()),
        _ => Ok(is_named),
    }
}

fn asks_for_help(name: &str, args: &[String]) -> bool {
    match args {
        [first, ..] if first == "--help" => true,
        [only] => only == "-h" && acts::reader_of(name).is_some(),
        _ => false,
    }
}

fn call(asks: AsksGit, args: &[String], folder: &Path) -> anyhow::Result<GitCall> {
    let args: Vec<String> = with_home(args, std::env::home_dir().as_deref())
        .into_iter()
        .map(|arg| match in_the_checkout_around(folder, &arg) {
            Some(there) => there.display().to_string(),
            None => arg,
        })
        .collect();
    let Some((for_git, words)) = before_the_subcommand(&args) else {
        return Ok(GitCall {
            checkout: None,
            does: Does::Unknown,
        });
    };
    let look = Look::at(asks, folder, for_git)?;
    let does = match words.split_first() {
        None => Does::OnlyReads,
        Some((name, args)) => does(look.as_ref(), name, args)?,
    };
    Ok(GitCall {
        checkout: look.map(|look| look.checkout),
        does,
    })
}

fn does(look: Option<&Look>, name: &str, args: &[String]) -> anyhow::Result<Does> {
    let reader = acts::reader_of(name);
    if asks_for_help(name, args) || only_reads::only_reads(name, args) {
        return Ok(Does::OnlyReads);
    }
    let (Some(look), Some(reader)) = (look, reader) else {
        return Ok(Does::Unknown);
    };
    match reader(look, args) {
        Ok(None) => Ok(Does::Unknown),
        Ok(Some(acts)) if acts.is_empty() => Ok(Does::OnlyReads),
        Ok(Some(acts)) => Ok(Does::Acts(acts)),
        Err(error) if error.is::<Refused>() => Ok(Does::Unknown),
        Err(error) => Err(error),
    }
}

pub fn with_home(args: &[String], home: Option<&Path>) -> Vec<String> {
    args.iter()
        .map(|arg| match (arg.strip_prefix('~'), home) {
            (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
                format!("{}{rest}", home.display())
            }
            _ => arg.clone(),
        })
        .collect()
}

const FORWARDED_WITH_A_VALUE: [&str; 5] = [
    "-C",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--attr-source",
];
const FORWARDED: [&str; 6] = [
    "--bare",
    "--no-replace-objects",
    "--literal-pathspecs",
    "--glob-pathspecs",
    "--noglob-pathspecs",
    "--icase-pathspecs",
];
const CHANGES_NO_ANSWER: [&str; 7] = [
    "-p",
    "--paginate",
    "-P",
    "--no-pager",
    "--no-optional-locks",
    "--no-lazy-fetch",
    "--no-advice",
];
const SETTINGS_THAT_NAME_NO_PROGRAM: [&str; 9] = [
    "clean.requireforce",
    "push.default",
    "core.excludesfile",
    "core.ignorecase",
    "core.worktree",
    "core.bare",
    "checkout.guess",
    "checkout.defaultremote",
    "remote.pushdefault",
];

fn names_no_program(setting: &str) -> bool {
    let key = setting
        .split('=')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    SETTINGS_THAT_NAME_NO_PROGRAM.contains(&key.as_str())
        || key.starts_with("branch.")
        || (key.starts_with("remote.") && (key.ends_with(".push") || key.ends_with(".mirror")))
}

fn before_the_subcommand(args: &[String]) -> Option<(Vec<String>, &[String])> {
    let mut for_git = Vec::new();
    let mut rest = args;
    while let Some((word, after)) = rest.split_first() {
        let name = word.split('=').next().unwrap_or_default();
        let has_its_value = name.len() < word.len();
        if FORWARDED_WITH_A_VALUE.contains(&word.as_str()) {
            let (value, after) = after.split_first()?;
            for_git.extend([word.clone(), value.clone()]);
            rest = after;
        } else if word == "-c" {
            let (setting, after) = after.split_first()?;
            if names_no_program(setting) {
                for_git.extend([word.clone(), setting.clone()]);
            }
            rest = after;
        } else if word == "--config-env" {
            rest = after.split_first()?.1;
        } else if FORWARDED.contains(&word.as_str())
            || (has_its_value && FORWARDED_WITH_A_VALUE.contains(&name))
        {
            for_git.push(word.clone());
            rest = after;
        } else if CHANGES_NO_ANSWER.contains(&word.as_str())
            || (has_its_value && matches!(name, "--config-env" | "--exec-path"))
        {
            rest = after;
        } else {
            break;
        }
    }
    Some((for_git, rest))
}

#[cfg(test)]
mod tests;
