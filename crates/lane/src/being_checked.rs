use std::path::Path;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};

use crate::Repo;
use crate::git::{Git, ToolError};

pub const BEING_CHECKED_REFS: &str = "refs/wf/being-checked/";
pub const STACK_LANDER_RUNS_REFS: &str = "refs/wf/stack-lander-runs/";
pub const BEING_CHECKED_FOR: SignedDuration = SignedDuration::from_mins(15);
pub const SAID_AGAIN_EVERY: SignedDuration = SignedDuration::from_mins(5);
pub const SETTLES_CONFLICTS: &str = "settles-conflicts";
pub const LEFT_TO_ITS_LANE: &str = "left-to-its-lane";
const SAYING_LIMIT: Duration = Duration::from_secs(60);

fn refs_of_the_branch(under: &str, repo: &Repo) -> String {
    format!("{under}{}/", repo.branch)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Says<'a> {
    pub(crate) in_hand: Vec<&'a str>,
    pub(crate) settles_conflicts: bool,
    pub(crate) left_to_their_lanes: Vec<&'a str>,
}

impl Says<'_> {
    pub(crate) fn nothing(&self) -> bool {
        *self == Says::default()
    }
}

pub(crate) fn say_only(repo: &Repo, says: &Says<'_>, until: Timestamp) -> Result<(), ToolError> {
    let refs = refs_of_the_branch(BEING_CHECKED_REFS, repo);
    let until = until.as_second();
    let in_hand = says.in_hand.iter();
    let left = says.left_to_their_lanes.iter();
    let mut named: Vec<String> = left
        .map(|head| format!("{refs}{LEFT_TO_ITS_LANE}/{head}"))
        .collect();
    if says.settles_conflicts {
        named.push(format!("{refs}{SETTLES_CONFLICTS}/{until}"));
    }
    let mut now_said: Vec<(&str, String)> = in_hand
        .map(|head| (*head, format!("{refs}{head}/{until}")))
        .collect();
    let tip;
    if !named.is_empty() {
        let branch = format!("refs/remotes/{}/{}", repo.remote, repo.branch);
        tip = Git::limited_to(SAYING_LIMIT).run(&repo.root, &["rev-parse", "--verify", &branch])?;
        now_said.extend(named.into_iter().map(|name| (tip.as_str(), name)));
    }
    say_only_these(repo, &refs, &now_said)
}

pub(crate) fn say_the_stack_lander_runs(
    repo: &Repo,
    tip: &str,
    until: Timestamp,
) -> Result<(), ToolError> {
    let refs = refs_of_the_branch(STACK_LANDER_RUNS_REFS, repo);
    let said = format!("{refs}{tip}/{}", until.as_second());
    say_only_these(repo, &refs, &[(tip, said)])
}

pub(crate) fn say_no_stack_lander_runs(repo: &Repo) -> Result<(), ToolError> {
    say_only_these(repo, &refs_of_the_branch(STACK_LANDER_RUNS_REFS, repo), &[])
}

fn say_only_these(repo: &Repo, refs: &str, now_said: &[(&str, String)]) -> Result<(), ToolError> {
    let git = Git::limited_to(SAYING_LIMIT);
    let Repo { root, remote, .. } = repo;
    let listed = git.run(root, &["for-each-ref", "--format=%(refname)", refs])?;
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
        .map(|(head, name)| format!("+{head}:{name}"))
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

pub(crate) fn is_in_hand(
    git: &Git,
    dir: &Path,
    repo: &Repo,
    head: &str,
    now: Timestamp,
) -> Result<bool, ToolError> {
    let refs = refs_of_the_branch(BEING_CHECKED_REFS, repo);
    let named = format!("{refs}{head}/");
    let settles = format!("{refs}{SETTLES_CONFLICTS}/");
    let left = format!("{refs}{LEFT_TO_ITS_LANE}/{head}");
    let patterns = [format!("{named}*"), format!("{settles}*"), left.clone()];
    let mut args = vec!["ls-remote", &repo.remote];
    args.extend(patterns.iter().map(String::as_str));
    let said = git.run(dir, &args)?;
    let left_to_its_lane = said.lines().any(|line| line.ends_with(&left));
    Ok(says_past(&said, &named, now) || (says_past(&said, &settles, now) && !left_to_its_lane))
}

pub(crate) fn stack_lander_runs(repo: &Repo, now: Timestamp) -> Result<bool, ToolError> {
    let refs = refs_of_the_branch(STACK_LANDER_RUNS_REFS, repo);
    let git = Git::limited_to(SAYING_LIMIT);
    let said = git.run(
        &repo.root,
        &["ls-remote", &repo.remote, &format!("{refs}*")],
    )?;
    let until = |line: &str| line.rsplit_once('/')?.1.parse::<i64>().ok();
    Ok(said
        .lines()
        .filter_map(until)
        .any(|until| until > now.as_second()))
}

fn says_past(said: &str, named: &str, now: Timestamp) -> bool {
    said.lines()
        .filter_map(|line| line.split_once('\t')?.1.strip_prefix(named)?.parse().ok())
        .any(|until: i64| until > now.as_second())
}
