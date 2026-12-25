use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use wf::anyhow::{self, Context};
use wf::guard::where_it_is_or_would_be;
use wf::report::shell::RanIn;
use wf::report::shell::git::{Act, Checkout, Does, GitCall, GitWords, what_git_would_do};

use super::GIT;

const TEMPORARY: [&str; 2] = ["/tmp", "/var/tmp"];
const FILE_URL: &str = "file://";
const MAKES_A_REPOSITORY: [&str; 2] = ["init", "clone"];
const SETS_FOR_ONE_CALL: &str = "-c";
const SETS_FROM_THE_ENVIRONMENT: &str = "--config-env";
const MOVES_A_PUSH: [&str; 4] = ["remote.", "url.", "branch.", "include"];

pub fn is_pushed_to(push: &RanIn, before: &[RanIn]) -> anyhow::Result<bool> {
    if moves_the_push(GitWords::of(&push.ran.args).before) {
        return Ok(false);
    }
    let call = match &push.folder {
        Some(folder) => what_git_would_do(&push.ran, folder)?,
        None => None,
    };
    let Some(GitCall {
        checkout: Some(checkout),
        does,
        ..
    }) = call
    else {
        return Ok(goes_nowhere_but_where_this_call_says(push, before));
    };
    let Does::Acts(acts) = does else {
        return Ok(false);
    };
    for act in acts {
        if let Act::Pushes(push) = act
            && !all_are_temporary(&checkout, &push.remote)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn moves_the_push(before: &[String]) -> bool {
    before.iter().enumerate().any(|(at, word)| {
        word.starts_with(SETS_FROM_THE_ENVIRONMENT)
            || (word == SETS_FOR_ONE_CALL
                && before.get(at + 1).is_some_and(|setting| {
                    let setting = setting.to_ascii_lowercase();
                    MOVES_A_PUSH.iter().any(|key| setting.starts_with(key))
                }))
    })
}

fn goes_nowhere_but_where_this_call_says(push: &RanIn, before: &[RanIn]) -> bool {
    let by_git = || before.iter().filter(|found| found.ran.program == GIT);
    let makes_its_repository =
        by_git().any(|found| MAKES_A_REPOSITORY.contains(&GitWords::of(&found.ran.args).name));
    makes_its_repository
        && !by_git()
            .chain([push])
            .flat_map(|found| &found.ran.args)
            .any(|word| may_be_on_another_machine(word))
}

fn may_be_on_another_machine(word: &str) -> bool {
    let is_a_url = word.contains("://") && !word.starts_with(FILE_URL);
    let is_as_scp_writes_it = word.split_once(':').is_some_and(|(host, _)| {
        host.contains(['@', '.']) && !host.contains('/') && !host.contains(char::is_whitespace)
    });
    is_a_url || is_as_scp_writes_it
}

fn all_are_temporary(checkout: &Checkout, remote: &str) -> anyhow::Result<bool> {
    let addresses = match git(checkout, &["remote", "get-url", "--push", "--all", remote])? {
        Some(addresses) => addresses,
        None => git(checkout, &["ls-remote", "--get-url", remote])?.unwrap_or_default(),
    };
    let from = checkout.work_tree.as_deref().unwrap_or(&checkout.git_dir);
    Ok(!addresses.is_empty()
        && addresses
            .lines()
            .all(|address| is_in_a_temporary_folder(address, from)))
}

fn is_in_a_temporary_folder(address: &str, from: &Path) -> bool {
    let path = address.strip_prefix(FILE_URL).unwrap_or(address);
    if !path.contains('/') || path.contains(':') {
        return false;
    }
    let there = where_it_is_or_would_be(&from.join(path));
    TEMPORARY
        .iter()
        .map(PathBuf::from)
        .chain([std::env::temp_dir()])
        .any(|folder| there.starts_with(where_it_is_or_would_be(&folder)))
}

fn git(checkout: &Checkout, args: &[&str]) -> anyhow::Result<Option<String>> {
    let mut command = Command::new(GIT);
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    let output = command
        .arg("--git-dir")
        .arg(&checkout.git_dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run git {}", args.join(" ")))?;
    Ok(output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned()))
}
