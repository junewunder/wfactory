use std::path::{Path, PathBuf};
use std::time::Duration;

use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use store::Store;
use tracker::{Brought, Cause, Unit, UnitId};

use crate::git::{AUTHOR, Git, ToolError};
use crate::pull_request::is_ancestor;
use crate::workspace::{TIP_STEP, WORKSPACE_STEP, holders, is_work_tree_root};
use crate::{Error, Fence, Repo, Stop, WORK_DIR, unit_branch};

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
        "nothing is taken, and the unit is as it was: the commits up to {head} conflict with {with}. In this session's checkout, merge every commit named here that its branch lacks, then take the unit again. Files in conflict:\n{}",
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
    let (conn, root) = (store.sql().map_err(Error::from)?, &repo.root);
    let next_attempt = unit.attempt.saturating_add(1);
    let on_its_branch = commit_named(&git, root, &format!("refs/heads/{branch}"))?;
    let restarts_from = tracker::previous_candidate(conn, unit.id, next_attempt)
        .map_err(Error::from)?
        .map(|candidate| {
            let cleaned = owner_may_have_cleaned(conn, unit.id, &candidate)?;
            Ok::<_, Error>((!(on_its_branch.is_some() && cleaned)).then_some(candidate.commit))
        })
        .transpose()?
        .flatten();
    let mut brings = not_yet_on_the_branch(conn, unit.id, next_attempt)?;
    brings.retain(|bring| bring.is_due(restarts_from.is_some()));
    brings.push(Bring {
        attempt: next_attempt,
        head: brought.head.clone(),
        was_in_a_tree: false,
    });
    let brings = without_those_in_another(&git, root, brings)?;
    let tips = match restarts_from {
        Some(commit) => vec![commit],
        None => tips_without_a_candidate(store, &git, (repo, state_dir), unit, on_its_branch)?,
    };
    if tips.is_empty() {
        return refuse_brings_that_conflict(&git, root, None, &brings);
    }
    let called = format!("the earlier work of unit {}", unit.id);
    for tip in tips {
        refuse_brings_that_conflict(&git, root, Some((tip, &called)), &brings)?;
    }
    Ok(())
}

fn refuse_brings_that_conflict(
    git: &Git,
    root: &Path,
    start: Option<(String, &str)>,
    brings: &[Bring],
) -> Result<(), NotBrought> {
    let mut joined: Vec<String> = start
        .iter()
        .map(|(tip, called)| format!("{called} at {tip}"))
        .collect();
    let mut onto = start.map(|(tip, _)| tip);
    for Bring { attempt, head, .. } in brings {
        onto = Some(match onto {
            None => head.clone(),
            Some(onto) => match merge_of(git, root, &onto, head)? {
                Merge::Clean { tree } => {
                    let parents = [onto, head.clone()];
                    commit_of(git, root, &tree, &parents, "Commits a take would bring")?
                }
                Merge::Conflict { files } => {
                    return Err(NotBrought::Conflicts {
                        head: head.clone(),
                        with: joined.join(" and "),
                        files,
                    });
                }
            },
        });
        joined.push(format!(
            "the commits up to {head}, which attempt {attempt} brought and which no work since holds"
        ));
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

fn tips_without_a_candidate(
    store: &Store,
    git: &Git,
    (repo, state_dir): (&Repo, &Path),
    unit: &Unit,
    on_its_branch: Option<String>,
) -> Result<Vec<String>, Error> {
    let (conn, root) = (store.sql()?, &repo.root);
    let mut tips = Vec::new();
    match (on_its_branch, &unit.starts_from) {
        (Some(tip), _) => {
            tips.push(tip);
            let local = format!("refs/heads/{}", unit_branch(store, unit.id)?);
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

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Bring {
    attempt: u32,
    pub(crate) head: String,
    #[serde(skip)]
    was_in_a_tree: bool,
}

impl Bring {
    pub(crate) fn is_due(&self, restarts_from_a_candidate: bool) -> bool {
        restarts_from_a_candidate || !self.was_in_a_tree
    }
}

pub(crate) fn not_yet_on_the_branch(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
) -> Result<Vec<Bring>, Error> {
    let candidate_of = tracker::previous_candidate(conn, unit, attempt)?.map(|made| made.attempt);
    let recorded: Vec<(u32, String, Option<u32>)> = conn
        .prepare(
            "SELECT attempt, head,
                    (SELECT min(effect.attempt) FROM effect
                     WHERE effect.unit = brought.unit AND effect.attempt >= brought.attempt
                       AND effect.attempt < ?2 AND kind = ?3 AND result IS NOT NULL)
             FROM brought WHERE unit = ?1 AND attempt <= ?2 ORDER BY attempt",
        )?
        .query_map(params![unit.0, attempt, WORKSPACE_STEP], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(recorded
        .into_iter()
        .filter(|(_, _, first_tree)| {
            first_tree.is_none_or(|tree| candidate_of.is_some_and(|candidate| candidate < tree))
        })
        .map(|(attempt, head, first_tree)| Bring {
            attempt,
            head,
            was_in_a_tree: first_tree.is_some(),
        })
        .collect())
}

pub(crate) fn without_those_in_another(
    git: &Git,
    root: &Path,
    brings: Vec<Bring>,
) -> Result<Vec<Bring>, Error> {
    let mut kept: Vec<Bring> = Vec::new();
    for bring in brings {
        let mut others = Vec::new();
        let mut is_in_another = false;
        for other in kept {
            is_in_another |=
                bring.head != other.head && is_ancestor(git, root, &bring.head, &other.head)?;
            if !is_ancestor(git, root, &other.head, &bring.head)? {
                others.push(other);
            }
        }
        if !is_in_another {
            others.push(bring);
        }
        kept = others;
    }
    Ok(kept)
}

struct TreeMade {
    on_the_branch: bool,
    base: String,
    head: String,
}

impl crate::Cx<'_> {
    pub(crate) fn bring_in(
        &self,
        git: &Git,
        branch: &str,
        base: &str,
        bring: &Bring,
    ) -> Result<(), Error> {
        let (root, head) = (&self.repo.root, bring.head.as_str());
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
                bring.attempt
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

    fn tree_made(&self) -> Result<Option<TreeMade>, Error> {
        Ok(self
            .store
            .sql()?
            .query_row(
                "SELECT kind = ?3, json_extract(result, '$.base'), json_extract(result, '$.head')
                 FROM effect
                 WHERE unit = ?1 AND attempt = ?2 AND kind IN (?3, ?4) AND result IS NOT NULL
                 ORDER BY seq DESC LIMIT 1",
                params![self.unit.id.0, self.attempt, WORKSPACE_STEP, TIP_STEP],
                |row| {
                    Ok(TreeMade {
                        on_the_branch: row.get(0)?,
                        base: row.get(1)?,
                        head: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    pub(crate) fn told_of_brought_commits(&self) -> Result<String, Stop> {
        if self.fence != Fence::Claim {
            return Ok(String::new());
        }
        let Some(tree) = self.tree_made()? else {
            return Ok(String::new());
        };
        let (git, root, conn) = (self.git(), &self.repo.root, self.store.sql()?);
        let brings = if tree.on_the_branch {
            every_bring(conn, self.unit.id, self.attempt)?
        } else {
            not_yet_on_the_branch(conn, self.unit.id, self.attempt)?
        };
        let mut to_tell = Vec::new();
        for bring in brings {
            let in_the_tree =
                is_ancestor(&git, root, &bring.head, &tree.head).map_err(Error::from)?;
            let landed = is_ancestor(&git, root, &bring.head, &tree.base).map_err(Error::from)?;
            if in_the_tree == tree.on_the_branch && !landed {
                to_tell.push(bring);
            }
        }
        let mut told = String::new();
        for Bring { attempt, head, .. } in without_those_in_another(&git, root, to_tell)? {
            let commits: Vec<String> = commits_not_on(&git, root, &head, &tree.base)
                .map_err(Error::from)?
                .into_iter()
                .map(|commit| commit.shown)
                .collect();
            let by = if attempt == self.attempt {
                String::from("this attempt")
            } else {
                format!("attempt {attempt}")
            };
            let place = if tree.on_the_branch {
                String::from(
                    "They are on this unit's branch already, and are judged as part of the work",
                )
            } else {
                format!(
                    "They are not in this work tree, which is on no branch: if the work needs them, merge {head}"
                )
            };
            told.push_str(&format!(
                "\n\nThe session that took {by} of this unit brought these commits from its own branch. {place}:\n{}",
                listed(&commits)
            ));
        }
        Ok(told)
    }
}

fn every_bring(conn: &Connection, unit: UnitId, attempt: u32) -> Result<Vec<Bring>, Error> {
    Ok(conn
        .prepare(
            "SELECT attempt, head FROM brought WHERE unit = ?1 AND attempt <= ?2 ORDER BY attempt",
        )?
        .query_map(params![unit.0, attempt], |row| {
            Ok(Bring {
                attempt: row.get(0)?,
                head: row.get(1)?,
                was_in_a_tree: false,
            })
        })?
        .collect::<Result<_, _>>()?)
}
