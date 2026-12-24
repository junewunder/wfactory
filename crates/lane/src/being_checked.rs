use std::path::Path;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};

use crate::Repo;
use crate::git::{Git, ToolError};

pub const BEING_CHECKED_REFS: &str = "refs/wf/being-checked/";
pub const STACK_LANDER_RUNS_REFS: &str = "refs/wf/stack-lander-runs/";
pub const BEING_CHECKED_FOR: SignedDuration = SignedDuration::from_mins(15);
pub const SAID_AGAIN_EVERY: SignedDuration = SignedDuration::from_mins(5);
const SAYING_LIMIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy)]
pub(crate) enum Says {
    BeingChecked,
    StackLanderRuns,
}

impl Says {
    fn refs(self, repo: &Repo) -> String {
        let under = match self {
            Says::BeingChecked => BEING_CHECKED_REFS,
            Says::StackLanderRuns => STACK_LANDER_RUNS_REFS,
        };
        format!("{under}{}/", repo.branch)
    }
}

pub(crate) fn say_only(
    says: Says,
    repo: &Repo,
    heads: &[&str],
    until: Timestamp,
) -> Result<(), ToolError> {
    let git = Git::limited_to(SAYING_LIMIT);
    let Repo { root, remote, .. } = repo;
    let refs = says.refs(repo);
    let listed = git.run(root, &["for-each-ref", "--format=%(refname)", &refs])?;
    let until = until.as_second();
    let now_said: Vec<(&str, String)> = heads
        .iter()
        .map(|head| (*head, format!("{refs}{head}/{until}")))
        .collect();
    let outdated: Vec<&str> = listed
        .lines()
        .filter(|name| now_said.iter().all(|(_, said)| said != name))
        .collect();
    if now_said.is_empty() && outdated.is_empty() {
        return Ok(());
    }
    let recorded = now_said
        .iter()
        .map(|(head, name)| format!("update {name} {head}\n"));
    update_refs(&git, root, recorded.collect())?;
    let mut refspecs: Vec<String> = now_said
        .iter()
        .map(|(head, name)| format!("{head}:{name}"))
        .collect();
    if !outdated.is_empty() {
        let mut args = vec!["ls-remote", remote];
        args.extend(&outdated);
        let on_the_remote = git.run(root, &args)?;
        let names = on_the_remote
            .lines()
            .filter_map(|line| line.split_once('\t'));
        refspecs.extend(names.map(|(_, name)| format!(":{name}")));
    }
    if !refspecs.is_empty() {
        let mut args = vec!["push", "-q", remote];
        args.extend(refspecs.iter().map(String::as_str));
        git.run(root, &args)?;
    }
    let forgotten = outdated.iter().map(|name| format!("delete {name}\n"));
    update_refs(&git, root, forgotten.collect())
}

fn update_refs(git: &Git, root: &Path, commands: String) -> Result<(), ToolError> {
    if !commands.is_empty() {
        git.bytes(root, &["update-ref", "--stdin"], Some(commands.as_bytes()))?;
    }
    Ok(())
}

pub(crate) fn is_being_checked(
    git: &Git,
    dir: &Path,
    repo: &Repo,
    head: &str,
    now: Timestamp,
) -> Result<bool, ToolError> {
    let pattern = format!("{}{head}/*", Says::BeingChecked.refs(repo));
    still_said(git, dir, repo, &pattern, now)
}

pub(crate) fn stack_lander_runs(repo: &Repo, now: Timestamp) -> Result<bool, ToolError> {
    let git = Git::limited_to(SAYING_LIMIT);
    let pattern = format!("{}*", Says::StackLanderRuns.refs(repo));
    still_said(&git, &repo.root, repo, &pattern, now)
}

fn still_said(
    git: &Git,
    dir: &Path,
    repo: &Repo,
    pattern: &str,
    now: Timestamp,
) -> Result<bool, ToolError> {
    let listed = git.run(dir, &["ls-remote", &repo.remote, pattern])?;
    Ok(listed
        .lines()
        .filter_map(|line| line.rsplit_once('/')?.1.parse::<i64>().ok())
        .any(|until| until > now.as_second()))
}
