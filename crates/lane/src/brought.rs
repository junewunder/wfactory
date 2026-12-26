use std::path::{Path, PathBuf};
use std::time::Duration;

use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, params};
use store::Store;
use tracker::{Brought, Cause, Unit, UnitId};

use crate::git::{AUTHOR, Git, ToolError};
use crate::pull_request::is_ancestor;
use crate::workspace::{WORKSPACE_STEP, holders, is_work_tree_root};
use crate::{Error, Repo, WORK_DIR, unit_branch};

pub const BROUGHT_REFS: &str = "refs/wf/brought/";
const SHOWN_AT_MOST: usize = 20;
const NO_LOCK_ON_THE_INDEX: (&str, &str) = ("GIT_OPTIONAL_LOCKS", "0");

#[derive(Debug, thiserror::Error)]
pub enum NotBrought {
    #[error(
        "nothing is taken: {} has changes that are not committed, and only commits can be brought. Commit them, or put them away, then take the unit again:\n{}",
        checkout.display(), listed(files)
    )]
    Uncommitted {
        checkout: PathBuf,
        files: Vec<String>,
    },
    #[error(
        "nothing is taken: a rebase is under way in {}, so its commits are not all on its head. Finish or abort it, then take the unit again",
        checkout.display()
    )]
    Rebasing { checkout: PathBuf },
    #[error(
        "nothing is taken: {} has no commit that {upstream} lacks, so there is nothing to bring. Take the unit without bring_commits",
        checkout.display()
    )]
    NoCommits { checkout: PathBuf, upstream: String },
    #[error(
        "nothing is taken: these commits are on the local branch {branch} and not on {upstream}, so they may be somebody's unpublished work. Push them first, or put this session's own commits on a branch that starts at {upstream}, then take the unit again:\n{}",
        listed(commits)
    )]
    Unpublished {
        branch: String,
        upstream: String,
        commits: Vec<String>,
    },
    #[error(
        "nothing is taken, and the unit is as it was: the commits up to {head} conflict with {with}. Merge or rebase onto that commit in this session's checkout, then take the unit again. Files in conflict:\n{}",
        listed(files)
    )]
    Conflicts {
        head: String,
        with: String,
        files: Vec<String>,
    },
    #[error(transparent)]
    Failed(#[from] Error),
}

impl From<ToolError> for NotBrought {
    fn from(error: ToolError) -> NotBrought {
        NotBrought::Failed(error.into())
    }
}

fn listed(lines: &[String]) -> String {
    let mut shown: Vec<String> = lines
        .iter()
        .take(SHOWN_AT_MOST)
        .map(|line| format!("- {line}"))
        .collect();
    if lines.len() > SHOWN_AT_MOST {
        shown.push(format!("- and {} more", lines.len() - SHOWN_AT_MOST));
    }
    shown.join("\n")
}

struct Commit {
    id: String,
    shown: String,
}

fn commits_not_on(
    git: &Git,
    dir: &Path,
    tip: &str,
    upstream: &str,
) -> Result<Vec<Commit>, ToolError> {
    let not_upstream = format!("^{upstream}");
    let args = [
        "log",
        "--no-show-signature",
        "--topo-order",
        "--reverse",
        "--format=%H %h %s",
        tip,
        &not_upstream,
        "--",
    ];
    Ok(git
        .run(dir, &args)?
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(id, shown)| Commit {
            id: id.to_owned(),
            shown: shown.to_owned(),
        })
        .collect())
}

fn commit_named(git: &Git, dir: &Path, name: &str) -> Result<Option<String>, ToolError> {
    let ran = git.ran(dir, &["rev-parse", "--verify", "--quiet", name])?;
    Ok((ran.code == Some(0)).then(|| ran.stdout.trim().to_owned()))
}

fn uncommitted(git: &Git, checkout: &Path) -> Result<Vec<String>, ToolError> {
    let args = [
        "status",
        "--porcelain",
        "-z",
        "--no-renames",
        "--untracked-files=all",
    ];
    let status = git.bytes_with(checkout, &args, &[NO_LOCK_ON_THE_INDEX], None)?;
    Ok(String::from_utf8_lossy(&status)
        .split('\0')
        .filter_map(|entry| entry.get(3..))
        .map(str::to_owned)
        .collect())
}

pub fn commits_to_bring(
    repo: &Repo,
    checkout: &Path,
    git_limit: Duration,
) -> Result<Brought, NotBrought> {
    let git = Git::limited_to(git_limit);
    let checkout_path = || checkout.to_path_buf();
    if git.rebasing(checkout)? {
        return Err(NotBrought::Rebasing {
            checkout: checkout_path(),
        });
    }
    let files = uncommitted(&git, checkout)?;
    if !files.is_empty() {
        return Err(NotBrought::Uncommitted {
            checkout: checkout_path(),
            files,
        });
    }
    let head = git.head(checkout)?;
    git.run(checkout, &["fetch", "-q", &repo.remote])?;
    let upstream = format!("{}/{}", repo.remote, repo.branch);
    let base = git.run(
        checkout,
        &["rev-parse", "--verify", &format!("refs/remotes/{upstream}")],
    )?;
    let own = commits_not_on(&git, checkout, &head, &base)?;
    if own.is_empty() {
        return Err(NotBrought::NoCommits {
            checkout: checkout_path(),
            upstream,
        });
    }
    if let Some(default) = commit_named(&git, checkout, &format!("refs/heads/{}", repo.branch))? {
        let on_the_default = commits_not_on(&git, checkout, &default, &base)?;
        let commits: Vec<String> = own
            .into_iter()
            .filter(|commit| on_the_default.iter().any(|other| other.id == commit.id))
            .map(|commit| commit.shown)
            .collect();
        if !commits.is_empty() {
            return Err(NotBrought::Unpublished {
                branch: repo.branch.clone(),
                upstream,
                commits,
            });
        }
    }
    let pin = format!("{BROUGHT_REFS}{head}");
    git.run(checkout, &["update-ref", &pin, &head])?;
    Ok(Brought { head, base })
}

pub fn let_go_of_brought(
    store: &Store,
    repo: &Repo,
    brought: &Brought,
    git_limit: Duration,
) -> Result<(), Error> {
    if tracker::unit_of_each_brought_head(store.sql()?)?.contains_key(&brought.head) {
        return Ok(());
    }
    let pin = format!("{BROUGHT_REFS}{}", brought.head);
    crate::lander::delete_ref(&Git::limited_to(git_limit), &repo.root, &pin)
}

pub(crate) enum Merge {
    Clean { tree: String },
    Conflict { files: Vec<String> },
}

pub(crate) fn merge_of(git: &Git, dir: &Path, onto: &str, head: &str) -> Result<Merge, Error> {
    let args = [
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        onto,
        head,
    ];
    let ran = git.ran(dir, &args)?;
    let mut lines = ran.stdout.lines().map(str::to_owned);
    match ran.code {
        Some(0) => Ok(Merge::Clean {
            tree: lines.next().unwrap_or_default(),
        }),
        Some(1) => Ok(Merge::Conflict {
            files: lines.skip(1).filter(|line| !line.is_empty()).collect(),
        }),
        _ => Err(crate::git::failed(dir, &args, &ran).into()),
    }
}

pub(crate) fn refuse_a_conflict(
    git: &Git,
    dir: &Path,
    brought: &Brought,
    with: &str,
    called: &str,
) -> Result<(), NotBrought> {
    match merge_of(git, dir, with, &brought.head)? {
        Merge::Clean { .. } => Ok(()),
        Merge::Conflict { files } => Err(NotBrought::Conflicts {
            head: brought.head.clone(),
            with: format!("{called} at {with}"),
            files,
        }),
    }
}

pub fn refuse_what_the_unit_cannot_take(
    store: &Store,
    (repo, state_dir, git_limit): (&Repo, &Path, Duration),
    checkout: &Path,
    unit: &Unit,
    brought: &Brought,
) -> Result<(), NotBrought> {
    if !matches!(unit.state, State::Queued | State::Stuck | State::Parked) {
        return Ok(());
    }
    let git = Git::limited_to(git_limit);
    let branch = unit_branch(store, unit.id)?;
    let current = git.ran(checkout, &["symbolic-ref", "--quiet", "HEAD"])?;
    if current.stdout.trim() == format!("refs/heads/{branch}") {
        return Err(Error::OwnersCheckoutOnTheUnitsBranch {
            unit: unit.id,
            branch,
            checkout: checkout.to_path_buf(),
        }
        .into());
    }
    let called = format!("the earlier work of unit {}", unit.id);
    for tip in tips_of_earlier_work(store, &git, (repo, state_dir), unit, &branch)? {
        refuse_a_conflict(&git, &repo.root, brought, &tip, &called)?;
    }
    Ok(())
}

pub(crate) fn owner_may_have_cleaned(
    conn: &Connection,
    unit: UnitId,
    candidate: &tracker::Candidate,
) -> Result<bool, Error> {
    let cause = Cause::brings_back();
    Ok(tracker::was_stuck_for_since(
        conn,
        unit,
        candidate.attempt,
        &cause,
    )?)
}

fn tips_of_earlier_work(
    store: &Store,
    git: &Git,
    (repo, state_dir): (&Repo, &Path),
    unit: &Unit,
    branch: &str,
) -> Result<Vec<String>, Error> {
    let (conn, root) = (store.sql()?, &repo.root);
    let local = format!("refs/heads/{branch}");
    let on_its_branch = commit_named(git, root, &local)?;
    let next_attempt = unit.attempt.saturating_add(1);
    if let Some(candidate) = tracker::previous_candidate(conn, unit.id, next_attempt)?
        && !(on_its_branch.is_some() && owner_may_have_cleaned(conn, unit.id, &candidate)?)
    {
        return Ok(vec![candidate.commit]);
    }
    let mut tips = Vec::new();
    match (&on_its_branch, &unit.starts_from) {
        (Some(tip), _) => {
            tips.push(tip.clone());
            tips.extend(left_uncommitted(git, root, state_dir, &local)?);
        }
        (None, Some(from)) => tips.extend(commit_named(git, root, &format!("{from}^{{commit}}"))?),
        (None, None) => {}
    }
    if let Some(fence) = tracker::fence_of(conn, unit.id)? {
        tips.push(crate::fence::start_of(git, root, repo.pushes_to(), &fence)?);
    }
    Ok(tips)
}

fn left_uncommitted(
    git: &Git,
    root: &Path,
    state_dir: &Path,
    local: &str,
) -> Result<Option<String>, Error> {
    let own_trees = state_dir.join(WORK_DIR);
    let porcelain = git.run(root, &["worktree", "list", "--porcelain"])?;
    for holder in holders(&porcelain, local) {
        let tree = Path::new(&holder);
        if !tree.starts_with(&own_trees) || !is_work_tree_root(git, tree) || git.is_clean(tree)? {
            continue;
        }
        let files = crate::files_here::files_as_they_stand(tree, "brought")?;
        let files = crate::files_here::git_tree_of(&files);
        let parents = [git.head(tree)?];
        let commit = commit_of(git, root, files, &parents, "Work left uncommitted")?;
        return Ok(Some(commit));
    }
    Ok(None)
}

pub(crate) fn commit_of(
    git: &Git,
    root: &Path,
    tree: &str,
    parents: &[String],
    message: &str,
) -> Result<String, Error> {
    let mut args: Vec<&str> = AUTHOR.to_vec();
    args.extend(["commit-tree", tree]);
    for parent in parents {
        args.extend(["-p", parent]);
    }
    args.extend(["-m", message]);
    Ok(git.run(root, &args)?)
}

pub(crate) fn not_yet_in_a_work_tree(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
) -> Result<Option<Brought>, Error> {
    let brought_by: Option<u32> = conn
        .query_row(
            "SELECT attempt FROM brought WHERE unit = ?1 AND attempt <= ?2 ORDER BY attempt DESC LIMIT 1",
            params![unit.0, attempt],
            |row| row.get(0),
        )
        .optional()?;
    let Some(brought_by) = brought_by else {
        return Ok(None);
    };
    let is_in_one: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM effect
         WHERE unit = ?1 AND attempt >= ?2 AND attempt < ?3 AND kind = ?4 AND result IS NOT NULL)",
        params![unit.0, brought_by, attempt, WORKSPACE_STEP],
        |row| row.get(0),
    )?;
    if is_in_one {
        return Ok(None);
    }
    Ok(tracker::brought_at(conn, unit, brought_by)?)
}

impl crate::Cx<'_> {
    pub(crate) fn bring_in(
        &self,
        git: &Git,
        branch: &str,
        base: &str,
        head: &str,
    ) -> Result<(), Error> {
        let root = &self.repo.root;
        self.present(git, head)?;
        let tip = git.run(root, &["rev-parse", &format!("refs/heads/{branch}")])?;
        if is_ancestor(git, root, head, &tip)? {
            return Ok(());
        }
        let brought = if is_ancestor(git, root, &tip, head)? {
            head.to_owned()
        } else {
            let tree = match merge_of(git, root, &tip, head)? {
                Merge::Clean { tree } => tree,
                Merge::Conflict { files } => {
                    return Err(Error::BroughtConflicts {
                        unit: self.unit.id,
                        head: head.to_owned(),
                        branch: branch.to_owned(),
                        files: files.join(", "),
                    });
                }
            };
            let message = format!(
                "{}\n\nCommits up to {head}, which the session that took attempt {} brought with it.",
                self.kept_branch_title(branch, base, [&tip, head])?,
                self.attempt
            );
            commit_of(git, root, &tree, &[tip.clone(), head.to_owned()], &message)?
        };
        git.run(root, &["branch", "-f", branch, &brought])?;
        tracing::info!(
            name: "workspace.commits_brought",
            unit = self.unit.id.0,
            attempt = self.attempt,
            branch,
            head,
            commit = brought,
            "workspace.commits_brought"
        );
        Ok(())
    }

    pub(crate) fn told_of_brought_commits(&self) -> Result<String, Error> {
        let Some(brought) = tracker::brought_at(self.store.sql()?, self.unit.id, self.attempt)?
        else {
            return Ok(String::new());
        };
        let commits: Vec<String> =
            commits_not_on(&self.git(), &self.repo.root, &brought.head, &brought.base)?
                .into_iter()
                .map(|commit| commit.shown)
                .collect();
        Ok(format!(
            "\n\nThis session brought the commits of its own branch, and they are on this unit's branch already. They are judged as part of the work:\n{}",
            listed(&commits)
        ))
    }
}
