use std::ffi::OsStr;
use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use git_places::ListedTree;
use serde::{Deserialize, Serialize};

use crate::brought::Bring;
use crate::commit_title::left_work_title;
use crate::git::Git;
use crate::land::Refusal;
use crate::work::work_tree_of;
use crate::{
    Cx, Error, Fence, Prepare, PrepareTree, Stop, TREES_LOCK, WORK_DIR, base_tree, kept_dir,
    landing_tree, unit_branch, work_tree,
};
use tracker::UnitId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    #[serde(deserialize_with = "crate::old_spelling::path_in_the_new_spelling")]
    pub path: PathBuf,
    #[serde(deserialize_with = "crate::old_spelling::branch_in_the_new_spelling")]
    pub branch: String,
    pub base: String,
    pub head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<String>,
}

pub const DETACHED: &str = "HEAD";

pub(crate) const WORKSPACE_STEP: &str = "workspace";

pub(crate) const TIP_STEP: &str = "workspace_at_tip";
pub(crate) const REBASE_START_STEP: &str = "rebase_start";
pub(crate) const LANDING_WORKSPACE_STEP: &str = "landing_workspace";
pub(crate) const BASE_WORKSPACE_STEP: &str = "base_workspace";
pub(crate) const REBASE_STEP: &str = "rebase_onto_tip";
pub(crate) const KEPT_WHEN_TAKEN: &str = "kept when attempt";

const LOCK_ON_A_TREE: &str = "locked";
const LOCKED_WHILE_GIT_ADDS_IT: &[u8] = b"initializing";
const WRITTEN_AFTER_THE_FILES: &str = "index";

#[derive(Serialize, Deserialize)]
struct RebaseStart {
    from: String,
    onto: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "rebase", rename_all = "snake_case")]
pub enum Rebase {
    Onto { head: String, onto: String },
    Conflict { onto: String },
}

#[derive(Serialize)]
struct LandingWorkspaceInput<'a> {
    commit: &'a str,
}

#[derive(Serialize)]
struct TipInput<'a> {
    remote: &'a str,
    branch: &'a str,
}

#[derive(Serialize)]
struct WorkspaceInput<'a> {
    remote: &'a str,
    branch: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    from_candidate: Option<FromCandidate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    starts_from: Option<&'a str>,
    #[serde(skip_serializing_if = "<[Bring]>::is_empty")]
    brings: &'a [Bring],
}

#[derive(Serialize)]
struct FromCandidate {
    id: i64,
    attempt: u32,
    commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousRefusal {
    pub refusal: Refusal,
    pub refusals: u32,
}

impl Cx<'_> {
    pub(crate) fn hold_tree_while_claimed(&self) -> Result<TreesHeld, Stop> {
        let trees = hold_trees(self.state_dir)?;
        self.fenced(self.store.sql()?)?;
        Ok(trees)
    }

    pub fn workspace(&mut self) -> Result<Workspace, Stop> {
        self.refuse_in_a_landing(WORKSPACE_STEP)?;
        self.refuse_mixed_trees(WORKSPACE_STEP, TIP_STEP)?;
        let repo = self.repo;
        let previous = tracker::previous_candidate(self.store.sql()?, self.unit.id, self.attempt)
            .map_err(Error::from)?;
        let owner_may_have_cleaned = previous
            .as_ref()
            .map(|candidate| {
                crate::brought::owner_may_have_cleaned(self.store.sql()?, self.unit.id, candidate)
            })
            .transpose()?
            .unwrap_or(false);
        let from_candidate = previous.map(|candidate| FromCandidate {
            id: candidate.id.0,
            attempt: candidate.attempt,
            commit: candidate.commit,
        });
        let start = from_candidate
            .as_ref()
            .map(|candidate| candidate.commit.clone());
        let starts_from = self.unit.starts_from.clone();
        let brings =
            crate::brought::not_yet_on_the_branch(self.store.sql()?, self.unit.id, self.attempt)?;
        let input = WorkspaceInput {
            remote: &repo.remote,
            branch: &repo.branch,
            from_candidate,
            starts_from: starts_from.as_deref(),
            brings: &brings,
        };
        let recorded = self.step(WORKSPACE_STEP, &input, |cx, in_flight| {
            let kept = owner_may_have_cleaned && cx.has_its_branch()?;
            let start = start.as_deref().filter(|_| !kept);
            let due: Vec<Bring> = brings
                .iter()
                .filter(|bring| bring.is_due(start.is_some()))
                .cloned()
                .collect();
            let workspace =
                cx.make_workspace(in_flight.resuming, start, starts_from.as_deref(), due)?;
            cx.prepare(&workspace)?;
            Ok(workspace)
        })?;
        self.own_tree(recorded)
    }

    pub fn workspace_at_tip(&mut self) -> Result<Workspace, Stop> {
        self.refuse_in_a_landing(TIP_STEP)?;
        self.refuse_mixed_trees(TIP_STEP, WORKSPACE_STEP)?;
        let brought = tracker::brought_at(self.store.sql()?, self.unit.id, self.attempt)
            .map_err(Error::from)?;
        if let Some(brought) = brought {
            return Err(Error::BroughtToNoBranch {
                unit: self.unit.id,
                head: brought.head,
            }
            .into());
        }
        let repo = self.repo;
        let input = TipInput {
            remote: &repo.remote,
            branch: &repo.branch,
        };
        self.step(TIP_STEP, &input, |cx, _| {
            let git = cx.git();
            let root = &cx.repo.root;
            git.run(root, &["fetch", "-q", &cx.repo.remote])
                .map_err(Error::from)?;
            let upstream = format!("{}/{}", cx.repo.remote, cx.repo.branch);
            let tip = git
                .run(root, &["rev-parse", &upstream])
                .map_err(Error::from)?;
            let path = work_tree(cx.state_dir, cx.unit.id, cx.attempt);
            let trees = hold_trees(cx.state_dir)?;
            cx.keep_work_left_in(&trees, &git, &path)?;
            drop(trees);
            let workspace = cx.make_detached_workspace(path, &tip)?;
            cx.prepare(&workspace)?;
            Ok(workspace)
        })
    }

    pub fn rebase_onto_tip(&mut self, workspace: &Workspace) -> Result<Rebase, Stop> {
        self.refuse_in_a_landing(REBASE_STEP)?;
        let input = TipInput {
            remote: &self.repo.remote,
            branch: &self.repo.branch,
        };
        let path = &workspace.path;
        let start = self.step(REBASE_START_STEP, &input, |cx, _| {
            let git = cx.git();
            if git.rebasing(path).map_err(Error::from)?
                || !git.is_clean(path).map_err(Error::from)?
            {
                return Err(Error::NotReadyToRebase { path: path.clone() }.into());
            }
            let from = git.head(path).map_err(Error::from)?;
            git.run(path, &["fetch", "-q", input.remote])
                .map_err(Error::from)?;
            let upstream = format!("refs/remotes/{}/{}", input.remote, input.branch);
            let onto = git
                .run(path, &["rev-parse", "--verify", &upstream])
                .map_err(Error::from)?;
            cx.refuse_to_bring_back(path, &from)?;
            Ok(RebaseStart { from, onto })
        })?;
        self.step(REBASE_STEP, &start, |cx, in_flight| {
            let _trees = cx.hold_tree_while_claimed()?;
            let git = cx.git();
            if in_flight.resuming && git.rebasing(path).map_err(Error::from)? {
                git.run(path, &["rebase", "--abort"]).map_err(Error::from)?;
            }
            let onto = start.onto.clone();
            let head = git.head(path).map_err(Error::from)?;
            if in_flight.resuming
                && crate::pull_request::is_ancestor(&git, path, &onto, &head)
                    .map_err(Error::from)?
            {
                return Ok(Rebase::Onto { head, onto });
            }
            if head != start.from || !git.is_clean(path).map_err(Error::from)? {
                return Err(Error::NotReadyToRebase { path: path.clone() }.into());
            }
            Ok(match git.rebase(path, &onto).map_err(Error::from)? {
                Some(head) => Rebase::Onto { head, onto },
                None => Rebase::Conflict { onto },
            })
        })
    }

    fn refuse_in_a_landing(&self, asked: &'static str) -> Result<(), Stop> {
        if self.fence != Fence::Claim {
            return Err(Stop::Broken(Error::LandingWorksInItsCandidate { asked }));
        }
        Ok(())
    }

    fn refuse_mixed_trees(&self, asked: &'static str, made: &'static str) -> Result<(), Stop> {
        let found: bool = self
            .store
            .sql()?
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM effect WHERE unit = ?1 AND attempt = ?2 AND kind = ?3)",
                rusqlite::params![self.unit.id.0, self.attempt, made],
                |row| row.get(0),
            )
            .map_err(Error::from)?;
        if found {
            return Err(Stop::Broken(Error::TreesMixed {
                unit: self.unit.id,
                attempt: self.attempt,
                asked,
                made,
            }));
        }
        Ok(())
    }

    pub fn previous_refusal(&self) -> Result<Option<PreviousRefusal>, Stop> {
        let Some(candidate) =
            tracker::previous_candidate(self.store.sql()?, self.unit.id, self.attempt)
                .map_err(Error::from)?
        else {
            return Ok(None);
        };
        let Some(recorded) = candidate.refusal else {
            return Ok(None);
        };
        let refusal =
            serde_json::from_value(recorded.clone()).map_err(|_| Error::CorruptCandidate {
                candidate: candidate.id.0,
                column: "refusal",
                value: recorded.to_string(),
            })?;
        Ok(Some(PreviousRefusal {
            refusal,
            refusals: self.unit.refusals,
        }))
    }

    pub(crate) fn landing_workspace(&mut self, commit: &str) -> Result<Workspace, Stop> {
        let input = LandingWorkspaceInput { commit };
        self.step(LANDING_WORKSPACE_STEP, &input, |cx, _| {
            let path = landing_tree(cx.state_dir, cx.unit.id, cx.attempt);
            let workspace = cx.make_detached_workspace(path, commit)?;
            cx.prepare(&workspace)?;
            Ok(workspace)
        })
    }

    pub(crate) fn base_workspace(&mut self, commit: &str) -> Result<Workspace, Stop> {
        let input = LandingWorkspaceInput { commit };
        self.step(BASE_WORKSPACE_STEP, &input, |cx, _| {
            let path = base_tree(cx.state_dir, cx.unit.id, cx.attempt);
            let workspace = cx.make_detached_workspace(path, commit)?;
            cx.prepare(&workspace)?;
            Ok(workspace)
        })
    }

    pub(crate) fn prepare(&self, workspace: &Workspace) -> Result<(), Stop> {
        self.prepare_tree(&workspace.path)
    }

    pub(crate) fn prepare_tree(&self, tree: &Path) -> Result<(), Stop> {
        let Some(prepare) = self.prepare else {
            return Ok(());
        };
        let failed = |why| Stop::PrepareFailed {
            tree: tree.to_path_buf(),
            why,
        };
        let kept = std::path::absolute(kept_dir(self.state_dir, &self.settings.holder))
            .map_err(|error| failed(error.to_string()))?;
        prepare_with(prepare, &self.repo.root, tree, &kept).map_err(failed)
    }

    pub(crate) fn make_detached_workspace(
        &self,
        path: PathBuf,
        commit: &str,
    ) -> Result<Workspace, Error> {
        let git = self.git();
        let root = &self.repo.root;
        let trees = hold_trees(self.state_dir)?;
        remove_work_tree(&trees, &git, root, &path)?;
        git.run(root, &["worktree", "prune"])?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| Error::Io {
                what: "create",
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let shown = path.to_string_lossy().into_owned();
        git.run(root, &["worktree", "add", "-q", "--detach", &shown, commit])?;
        drop(trees);
        let upstream = format!("{}/{}", self.repo.remote, self.repo.branch);
        Ok(Workspace {
            base: git.run(root, &["rev-parse", &upstream])?,
            head: git.head(&path)?,
            path,
            branch: String::from(DETACHED),
            held_by: None,
        })
    }

    fn keep_work_left_in(&self, _trees: &TreesHeld, git: &Git, tree: &Path) -> Result<(), Error> {
        if !is_whole_work_tree(git, &self.repo.root, tree)? || git.is_clean(tree)? {
            return Ok(());
        }
        let made_for = tree
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(work_tree_of);
        let left_by = made_for.map_or_else(
            || format!("in {}", tree.display()),
            |(_, attempt)| format!("by attempt {attempt}"),
        );
        let (unit, attempt) = made_for.unwrap_or((self.unit.id, self.attempt));
        let title = left_work_title(self.store, git, tree, &self.unit, attempt)?;
        let message = format!(
            "{title}\n\nWork left {left_by}, {KEPT_WHEN_TAKEN} {} took the branch.",
            self.attempt
        );
        let git = git.in_trees_of(self.store, unit, attempt);
        let commits = git.commits.for_left_work(self.store, unit, attempt)?;
        git.with_commits(&commits).commit_all(tree, &message)?;
        Ok(())
    }

    pub(crate) fn present(&self, git: &Git, commit: &str) -> Result<(), Error> {
        let present = git
            .ran(
                &self.repo.root,
                &["cat-file", "-e", &format!("{commit}^{{commit}}")],
            )?
            .code
            == Some(0);
        if present {
            return Ok(());
        }
        Err(Error::StartMissing {
            unit: self.unit.id,
            commit: commit.to_owned(),
        })
    }

    fn keep_on(
        &self,
        git: &Git,
        branch: &str,
        base: &str,
        start: &str,
        kept: &str,
    ) -> Result<String, Error> {
        let root = &self.repo.root;
        let merged = git.ran(root, &["merge-tree", "--write-tree", start, kept])?;
        let (tree, merged) = match merged.code {
            Some(0) => (
                merged
                    .stdout
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                true,
            ),
            Some(1) => (
                git.run(root, &["rev-parse", &format!("{start}^{{tree}}")])?,
                false,
            ),
            _ => {
                return Err(crate::git::failed(
                    root,
                    &["merge-tree", "--write-tree", start, kept],
                    &merged,
                )
                .into());
            }
        };
        let how = if merged {
            "merged in"
        } else {
            "kept in history only, since it conflicts with the claim's branch"
        };
        let message = format!(
            "{}\n\nWork left on {branch} at {kept}, {KEPT_WHEN_TAKEN} {} took the branch: {how}.",
            self.kept_branch_title(branch, base, [start, kept])?,
            self.attempt
        );
        let parents = [start.to_owned(), kept.to_owned()];
        let commit = crate::brought::commit_of(git, root, &tree, &parents, &message)?;
        tracing::info!(
            name: "workspace.work_kept",
            unit = self.unit.id.0,
            attempt = self.attempt,
            branch,
            kept,
            merged,
            commit,
            "workspace.work_kept"
        );
        Ok(commit)
    }

    fn has_its_branch(&self) -> Result<bool, Error> {
        let branch = format!("refs/heads/{}", unit_branch(self.store, self.unit.id)?);
        let args = ["rev-parse", "--verify", "--quiet", &branch];
        Ok(self.git().ran(&self.repo.root, &args)?.code == Some(0))
    }

    fn make_workspace(
        &self,
        resuming: bool,
        start: Option<&str>,
        starts_from: Option<&str>,
        brings: Vec<Bring>,
    ) -> Result<Workspace, Error> {
        let git = self.git();
        let root = &self.repo.root;
        let branch = unit_branch(self.store, self.unit.id)?;
        let path = work_tree(self.state_dir, self.unit.id, self.attempt);
        let upstream = format!("{}/{}", self.repo.remote, self.repo.branch);
        if resuming {
            let trees = hold_trees(self.state_dir)?;
            if is_half_made(&git, root, &path)? {
                remove_half_made(&trees, &git, root, &path)?;
            }
        }
        if resuming && on_branch(&git, &path, &branch) {
            return Ok(Workspace {
                base: git.run(root, &["rev-parse", &upstream])?,
                head: git.head(&path)?,
                path,
                branch,
                held_by: None,
            });
        }
        git.run(root, &["fetch", "-q", &self.repo.remote])?;
        let base = git.run(root, &["rev-parse", &upstream])?;
        let local = format!("refs/heads/{branch}");
        let trees = hold_trees(self.state_dir)?;
        for bring in &brings {
            self.present(&git, &bring.head)?;
        }
        let brings = crate::brought::without_those_in_another(&git, root, brings)?;
        git.run(root, &["worktree", "prune"])?;
        let own_trees = self.state_dir.join(WORK_DIR);
        let held = holders(&git, root, &local)?;
        if let Some(taken) = self.taken_by
            && held
                .iter()
                .any(|holder| os::is_same_folder(holder, &taken.checkout))
        {
            return Err(Error::OwnersCheckoutOnTheUnitsBranch {
                unit: self.unit.id,
                branch,
                checkout: taken.checkout.clone(),
            });
        }
        for holder in held {
            let holder = holder.as_path();
            if holder.starts_with(&own_trees) {
                if remove_half_made(&trees, &git, root, holder)? {
                    continue;
                }
                self.keep_work_left_in(&trees, &git, holder)?;
                let shown = holder.to_string_lossy();
                let mut remove = vec!["worktree", "remove", "--force"];
                if git_left_it_locked(holder)? {
                    remove.push("--force");
                }
                remove.push(&shown);
                git.run(root, &remove)?;
            } else {
                let_go_of_the_branch(&git, holder, &branch, self.unit.id)?;
            }
        }
        match start {
            Some(commit) => {
                git.run(root, &["branch", "-f", &branch, commit])?;
            }
            None => {
                let exists = git
                    .ran(root, &["rev-parse", "--verify", "--quiet", &local])?
                    .code
                    == Some(0);
                let fenced = tracker::fence_of(self.store.sql()?, self.unit.id)?;
                match starts_from {
                    _ if let Some(fence) = fenced => {
                        let mut start =
                            crate::fence::start_of(&git, root, self.repo.pushes_to(), &fence)?;
                        let mut keep = Vec::new();
                        if exists {
                            keep.push(git.run(root, &["rev-parse", &local])?);
                        } else if let Some(commit) = starts_from {
                            self.present(&git, commit)?;
                            keep.push(commit.to_owned());
                        }
                        for kept in keep {
                            if !crate::pull_request::is_ancestor(&git, root, &kept, &start)? {
                                start = self.keep_on(&git, &branch, &base, &start, &kept)?;
                            }
                        }
                        git.run(root, &["branch", "-f", &branch, &start])?;
                    }
                    _ if exists => {}
                    Some(commit) => {
                        self.present(&git, commit)?;
                        git.run(root, &["branch", &branch, commit])?;
                    }
                    None => {
                        let first = brings.first().map_or(&upstream, |bring| &bring.head);
                        git.run(root, &["branch", &branch, first])?;
                    }
                }
            }
        }
        for bring in &brings {
            self.bring_in(&git, &branch, &base, bring)?;
        }
        if path.exists() {
            std::fs::remove_dir_all(&path).map_err(|source| Error::Io {
                what: "remove",
                path: path.clone(),
                source,
            })?;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| Error::Io {
                what: "create",
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let shown = path.to_string_lossy().into_owned();
        git.run(root, &["worktree", "add", "-q", &shown, &branch])?;
        drop(trees);
        Ok(Workspace {
            head: git.head(&path)?,
            path,
            branch,
            base,
            held_by: None,
        })
    }
}

pub(crate) fn prepare_with(
    prepare: Prepare,
    checkout: &Path,
    tree: &Path,
    kept: &Path,
) -> Result<(), String> {
    std::fs::create_dir_all(kept)
        .map_err(|error| format!("cannot create {}: {error}", kept.display()))?;
    prepare(&PrepareTree {
        checkout,
        tree,
        kept,
    })
}

fn unless_absent<T>(
    what: &'static str,
    path: &Path,
    found: std::io::Result<T>,
) -> Result<Option<T>, Error> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(source) => Err(Error::Io {
            what,
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn path_written_in(file: &Path, after: &[u8]) -> Result<Option<PathBuf>, Error> {
    let written = unless_absent("read", file, std::fs::read(file))?;
    Ok(written
        .as_deref()
        .and_then(|written| written.strip_prefix(after))
        .map(|path| PathBuf::from(OsStr::from_bytes(path.trim_ascii()))))
}

fn record_named_in(tree: &Path) -> Result<Option<PathBuf>, Error> {
    let link = tree.join(".git");
    let entry = unless_absent("read", &link, link.symlink_metadata())?;
    if !entry.is_some_and(|entry| entry.is_file()) {
        return Ok(None);
    }
    Ok(path_written_in(&link, b"gitdir:")?.map(|record| tree.join(record)))
}

fn git_never_wrote_all_files(record: &Path) -> Result<bool, Error> {
    let has = |name| {
        let path = record.join(name);
        unless_absent("read", &path, path.symlink_metadata()).map(|entry| entry.is_some())
    };
    Ok(has(LOCK_ON_A_TREE)? && !has(WRITTEN_AFTER_THE_FILES)?)
}

fn is_record_of(record: &Path, tree: &Path) -> Result<bool, Error> {
    let link = path_written_in(&record.join("gitdir"), b"")?;
    Ok(link.is_some_and(|link| {
        record
            .join(link)
            .parent()
            .is_some_and(|made| os::is_same_folder(made, tree))
    }))
}

fn records_of_trees(git: &Git, root: &Path) -> Result<PathBuf, Error> {
    let common = git.run(root, &["rev-parse", "--git-common-dir"])?;
    Ok(root.join(common).join("worktrees"))
}

fn half_made_records(git: &Git, root: &Path, tree: &Path) -> Result<Vec<PathBuf>, Error> {
    if let Some(record) = record_named_in(tree)? {
        let is_half_made = git_never_wrote_all_files(&record)?
            && is_record_of(&record, tree)?
            && record.parent().map_or(Ok(false), |records| {
                records_of_trees(git, root).map(|ours| os::is_same_folder(records, &ours))
            })?;
        return Ok(is_half_made.then_some(record).into_iter().collect());
    }
    let records = records_of_trees(git, root)?;
    let mut found = Vec::new();
    for record in unless_absent("read", &records, std::fs::read_dir(&records))?
        .into_iter()
        .flatten()
    {
        let record = record
            .map_err(|source| Error::Io {
                what: "read",
                path: records.clone(),
                source,
            })?
            .path();
        if git_never_wrote_all_files(&record)? && is_record_of(&record, tree)? {
            found.push(record);
        }
    }
    Ok(found)
}

pub(crate) fn is_half_made(git: &Git, root: &Path, tree: &Path) -> Result<bool, Error> {
    if !half_made_records(git, root, tree)?.is_empty() {
        return Ok(true);
    }
    match record_named_in(tree)? {
        Some(record) if git_never_wrote_all_files(&record)? => Err(Error::WorkOutOfReach {
            path: tree.to_path_buf(),
        }),
        _ => Ok(false),
    }
}

pub(crate) fn is_whole_work_tree(git: &Git, root: &Path, tree: &Path) -> Result<bool, Error> {
    Ok(!is_half_made(git, root, tree)? && is_work_tree_root(git, tree))
}

fn git_left_it_locked(tree: &Path) -> Result<bool, Error> {
    let Some(record) = record_named_in(tree)? else {
        return Ok(false);
    };
    let lock = record.join(LOCK_ON_A_TREE);
    let why = unless_absent("read", &lock, std::fs::read(&lock))?;
    Ok(why.is_some_and(|why| why.trim_ascii() == LOCKED_WHILE_GIT_ADDS_IT))
}

fn remove_half_made(
    _trees: &TreesHeld,
    git: &Git,
    root: &Path,
    tree: &Path,
) -> Result<bool, Error> {
    let records = half_made_records(git, root, tree)?;
    if records.is_empty() {
        return Ok(false);
    }
    unless_absent("remove", tree, std::fs::remove_dir_all(tree))?;
    for record in records {
        let lock = record.join(LOCK_ON_A_TREE);
        unless_absent("remove", &lock, std::fs::remove_file(&lock))?;
    }
    git.run(root, &["worktree", "prune"])?;
    tracing::warn!(
        name: "workspace.half_made_removed",
        path = %tree.display(),
        "workspace.half_made_removed"
    );
    Ok(true)
}

pub(crate) fn is_work_tree_root(git: &Git, path: &Path) -> bool {
    let (Ok(top), Ok(path)) = (
        git.run(path, &["rev-parse", "--show-toplevel"]),
        std::fs::canonicalize(path),
    ) else {
        return false;
    };
    std::fs::canonicalize(top).is_ok_and(|top| top == path)
}

pub(crate) fn let_go_of_the_branch(
    git: &Git,
    tree: &Path,
    branch: &str,
    unit: UnitId,
) -> Result<bool, Error> {
    if !on_branch(git, tree, branch) {
        return Ok(false);
    }
    let head = git.head(tree)?;
    git.run(tree, &["switch", "-q", "--detach"])?;
    tracing::info!(
        name: "branch.let_go",
        unit = unit.0,
        tree = %tree.display(),
        branch,
        head,
        "branch.let_go"
    );
    Ok(true)
}

pub(crate) fn on_branch(git: &Git, path: &Path, branch: &str) -> bool {
    path.is_dir()
        && git
            .run(path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .is_ok_and(|current| current == branch)
}

pub(crate) fn holders(
    git: &Git<'_>,
    dir: &Path,
    local: &str,
) -> Result<Vec<PathBuf>, crate::ToolError> {
    let listed = git.work_trees(dir)?;
    Ok(holders_among(&listed, local).map(Path::to_owned).collect())
}

pub(crate) fn holders_among<'a>(
    listed: &'a [ListedTree],
    local: &'a str,
) -> impl Iterator<Item = &'a Path> {
    listed
        .iter()
        .filter(move |tree| tree.branch.as_deref() == Some(local))
        .map(|tree| tree.path.as_path())
}

#[derive(Debug)]
pub struct TreesHeld {
    _file: File,
}

pub fn hold_trees(state_dir: &Path) -> Result<TreesHeld, Error> {
    std::fs::create_dir_all(state_dir).map_err(|source| Error::Io {
        what: "create",
        path: state_dir.to_path_buf(),
        source,
    })?;
    let path = state_dir.join(TREES_LOCK);
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|source| Error::Io {
            what: "open",
            path: path.clone(),
            source,
        })?;
    file.lock().map_err(|source| Error::Io {
        what: "lock",
        path,
        source,
    })?;
    Ok(TreesHeld { _file: file })
}

pub(crate) fn remove_work_tree(
    trees: &TreesHeld,
    git: &Git,
    root: &Path,
    path: &Path,
) -> Result<(), Error> {
    if remove_half_made(trees, git, root, path)? || !path.exists() {
        return Ok(());
    }
    let shown = path.to_string_lossy().into_owned();
    if git
        .run(root, &["worktree", "remove", "--force", "--force", &shown])
        .is_err()
        && path.exists()
    {
        std::fs::remove_dir_all(path).map_err(|source| Error::Io {
            what: "remove",
            path: path.to_path_buf(),
            source,
        })?;
        git.run(root, &["worktree", "prune"])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::holders_among;

    #[test]
    fn only_work_trees_on_the_branch_hold_it() {
        let listed = b"worktree /repo\nHEAD 1111111111111111111111111111111111111111\nbranch refs/heads/main\n\nworktree /w/a1\nHEAD 2222222222222222222222222222222222222222\nbranch refs/heads/topic-1\n\nworktree /w/other\nHEAD 3333333333333333333333333333333333333333\nbranch refs/heads/topic-12\n\nworktree /w/detached\nHEAD 4444444444444444444444444444444444444444\ndetached\n\n";
        let listed = git_places::listed_trees(listed).unwrap();
        let holding: Vec<&Path> = holders_among(&listed, "refs/heads/topic-1").collect();
        assert_eq!(holding, [Path::new("/w/a1")]);
    }
}
