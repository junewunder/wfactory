use std::path::{Path, PathBuf};

use jiff::Timestamp;
use machines::unit::State;
use serde::Serialize;
use store::Store;
use tracker::{Tracker, UnitId};

use crate::git::Git;
use crate::persons_trees::{NewTree, PersonsTrees, TreeRefused};
use crate::pull_request::{fetch_branch, is_ancestor};
use crate::work_start::{
    can_leave_its_commit, checked_out_in, commit_of, is_same, is_within, main_work_tree,
};
use crate::workspace::hold_trees;
use crate::{DEFAULT_GIT_LIMIT, Error, StartRefused, Starting, ToolError};

const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);
const SHORT_COMMIT: usize = 9;
const NOT_THERE_YET: &str = "";

pub struct EarlierBranch<'a> {
    pub starting: &'a Starting,
    pub root: &'a Path,
    pub state_dir: &'a Path,
    pub remote: &'a str,
    pub branch: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitSeen {
    pub commit: String,
    pub at: Timestamp,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForcedPush {
    pub was_at: String,
    pub only_here: Vec<CommitSeen>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalBranch {
    pub at: String,
    pub checked_out_in: Option<PathBuf>,
    pub remote_lacks: Vec<CommitSeen>,
    pub lacks_of_the_remote: Vec<CommitSeen>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BranchStands {
    pub on_the_remote: Option<String>,
    pub pushed_with_force: Option<ForcedPush>,
    pub local: Option<LocalBranch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitOfBranch {
    pub id: UnitId,
    pub title: String,
    pub state: String,
    pub is_over: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhoseCommits {
    Local,
    Remote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PickedUp {
    pub work_in: PathBuf,
    pub branch: String,
    pub at: String,
    pub was_checked_out: bool,
    pub behind_the_remote: usize,
    pub local_commits_kept_as: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum NotPickedUp {
    #[error("neither the remote nor this clone has the branch {0} any more")]
    Gone(String),
    #[error("this clone has no local branch {0}")]
    NoLocalBranch(String),
    #[error("the remote has no branch {0}")]
    NotOnTheRemote(String),
    #[error(
        "the local branch {0} has commits that the remote's lacks, so say which to go on with: from: local or from: remote in the tool, --from by hand. With remote, the local ones are kept on a branch of their own"
    )]
    Choose(String),
    #[error("the branch {branch} is checked out in {}, the work tree of a unit: take the unit instead", tree.display())]
    InAUnitsTree { branch: String, tree: PathBuf },
    #[error(transparent)]
    Place(Box<StartRefused>),
}

impl<E: Into<StartRefused>> From<E> for NotPickedUp {
    fn from(why: E) -> NotPickedUp {
        NotPickedUp::Place(Box::new(why.into()))
    }
}

fn commits_among(root: &Path, revisions: &[&str]) -> Result<Vec<CommitSeen>, ToolError> {
    let args = [
        &["log", "--no-show-signature", "--format=%H %ct %s"],
        revisions,
        &["--"],
    ]
    .concat();
    Ok(GIT
        .run(root, &args)?
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, ' ');
            Some(CommitSeen {
                commit: fields.next()?.to_owned(),
                at: Timestamp::from_second(fields.next()?.parse().ok()?).ok()?,
                subject: fields.next().unwrap_or_default().to_owned(),
            })
        })
        .collect())
}

impl BranchStands {
    pub fn has_here_what_the_remote_lacks(&self) -> bool {
        self.local
            .as_ref()
            .is_some_and(|local| self.on_the_remote.is_none() || !local.remote_lacks.is_empty())
    }
}

impl EarlierBranch<'_> {
    fn local(&self) -> String {
        format!("refs/heads/{}", self.branch)
    }

    pub fn works_in_a_units_tree(&self) -> bool {
        is_within(self.root, self.state_dir)
    }

    pub fn unit(&self, database: &Path) -> Result<Option<UnitOfBranch>, Error> {
        if !database.exists() {
            return Ok(None);
        }
        let mut store = Store::open_to_read(database)?;
        let Some(id) = tracker::branch_owners(store.sql()?)?.remove(self.branch) else {
            return Ok(None);
        };
        let (unit, _) = Tracker::new(&mut store).show(id)?;
        Ok(Some(UnitOfBranch {
            id,
            title: unit.title,
            state: unit.state.to_string(),
            is_over: matches!(unit.state, State::Done | State::Dropped),
        }))
    }

    pub fn looked_at(&self) -> Result<BranchStands, ToolError> {
        let (root, branch, local) = (self.root, self.branch, self.local());
        let tracking = format!("refs/remotes/{}/{branch}", self.remote);
        let was = commit_of(root, &tracking)?;
        let tip = fetch_branch(&GIT, root, self.remote, branch, &tracking)?;
        let pushed_with_force = match (was, &tip) {
            (Some(was_at), Some(tip)) if !is_ancestor(&GIT, root, &was_at, tip)? => {
                Some(ForcedPush {
                    only_here: commits_among(root, &[&was_at, "--not", "--remotes"])?,
                    was_at,
                })
            }
            _ => None,
        };
        let local = match commit_of(root, &local)? {
            None => None,
            Some(at) => Some(LocalBranch {
                checked_out_in: checked_out_in(root, &local)?,
                remote_lacks: match &tip {
                    Some(tip) => commits_among(root, &[&at, "--not", tip])?,
                    None => commits_among(root, &[&at, "--not", "--remotes"])?,
                },
                lacks_of_the_remote: match &tip {
                    Some(tip) => commits_among(root, &[tip, "--not", &at])?,
                    None => Vec::new(),
                },
                at,
            }),
        };
        Ok(BranchStands {
            on_the_remote: tip,
            pushed_with_force,
            local,
        })
    }

    pub fn picked_up(
        &self,
        stands: &BranchStands,
        whose: Option<WhoseCommits>,
        in_a_new_tree: bool,
    ) -> Result<PickedUp, NotPickedUp> {
        let branch = || self.branch.to_owned();
        let tip = stands.on_the_remote.as_ref();
        let Some(local) = &stands.local else {
            if whose == Some(WhoseCommits::Local) {
                return Err(NotPickedUp::NoLocalBranch(branch()));
            }
            let tip = tip.ok_or_else(|| NotPickedUp::Gone(branch()))?;
            return self.placed(None, tip, in_a_new_tree, None);
        };
        let has_its_own = !local.remote_lacks.is_empty();
        match whose {
            None if has_its_own => Err(NotPickedUp::Choose(branch())),
            Some(WhoseCommits::Remote) => {
                let tip = tip.ok_or_else(|| NotPickedUp::NotOnTheRemote(branch()))?;
                let kept_as = has_its_own.then(|| {
                    let at = local.at.get(..SHORT_COMMIT).unwrap_or(&local.at);
                    format!("{}-kept-{at}", self.branch)
                });
                self.placed(Some(local), tip, in_a_new_tree, kept_as)
            }
            _ => {
                let at = tip.filter(|_| !has_its_own).unwrap_or(&local.at);
                self.placed(Some(local), at, in_a_new_tree, None)
            }
        }
    }

    fn placed(
        &self,
        local: Option<&LocalBranch>,
        at: &str,
        in_a_new_tree: bool,
        kept_as: Option<String>,
    ) -> Result<PickedUp, NotPickedUp> {
        let branch = self.branch;
        let was_at = local.map(|local| local.at.as_str());
        let holder = local.and_then(|local| local.checked_out_in.as_deref());
        let picked_up = PickedUp {
            work_in: self.root.to_path_buf(),
            branch: branch.to_owned(),
            at: at.to_owned(),
            was_checked_out: holder.is_some(),
            behind_the_remote: 0,
            local_commits_kept_as: kept_as,
        };
        let kept_as = picked_up.local_commits_kept_as.as_deref();
        let picked_up = match holder {
            Some(tree) if !is_same(tree, self.root) && is_within(tree, self.state_dir) => {
                return Err(NotPickedUp::InAUnitsTree {
                    branch: branch.to_owned(),
                    tree: tree.to_path_buf(),
                });
            }
            Some(tree) if !is_same(tree, self.root) && kept_as.is_some() => {
                return Err(StartRefused::CheckedOutElsewhere {
                    branch: branch.to_owned(),
                    tree: tree.to_path_buf(),
                }
                .into());
            }
            Some(tree) if was_at == Some(at) || !is_same(tree, self.root) => PickedUp {
                work_in: tree.to_path_buf(),
                at: was_at.unwrap_or(at).to_owned(),
                behind_the_remote: local.map_or(0, |local| local.lacks_of_the_remote.len()),
                ..picked_up
            },
            None if in_a_new_tree => {
                let main = main_work_tree(self.root)?;
                let trees = PersonsTrees {
                    main: &main,
                    state_dir: self.state_dir,
                    prepare: self.starting.prepare,
                };
                let place = trees.place_of(branch)?;
                if place.symlink_metadata().is_ok() {
                    return Err(TreeRefused::FolderTaken(place).into());
                }
                self.keeps(kept_as, was_at)?;
                if let Some(was_at) = was_at {
                    GIT.run(self.root, &["update-ref", &self.local(), at, was_at])?;
                }
                let made = trees.make(&NewTree {
                    branch,
                    from: was_at.is_none().then_some(at),
                    asked_in: self.root,
                })?;
                PickedUp {
                    work_in: made.path,
                    ..picked_up
                }
            }
            _ => {
                can_leave_its_commit(self.root)?;
                self.keeps(kept_as, was_at)?;
                let _trees = hold_trees(self.state_dir)?;
                GIT.run(self.root, &["worktree", "prune"])?;
                let switch = ["switch", "-q", "--no-track", "-C", branch, at];
                GIT.run(self.root, &switch)?;
                picked_up
            }
        };
        self.is_pushed_where_it_came_from();
        tracing::info!(
            name: "work.picked_up",
            branch,
            at = picked_up.at,
            work_in = %picked_up.work_in.display(),
            was_checked_out = picked_up.was_checked_out,
            local_commits_kept_as = picked_up.local_commits_kept_as,
            "work.picked_up"
        );
        Ok(picked_up)
    }

    fn keeps(&self, kept_as: Option<&str>, was_at: Option<&str>) -> Result<(), ToolError> {
        let (Some(kept_as), Some(was_at)) = (kept_as, was_at) else {
            return Ok(());
        };
        let kept_as = format!("refs/heads/{kept_as}");
        if commit_of(self.root, &kept_as)?.as_deref() != Some(was_at) {
            let args = ["update-ref", &kept_as, was_at, NOT_THERE_YET];
            GIT.run(self.root, &args)?;
        }
        Ok(())
    }

    fn is_pushed_where_it_came_from(&self) {
        let setting = |name: &str| format!("branch.{}.{name}", self.branch);
        let merge = setting("merge");
        let known = GIT.ran(self.root, &["config", "--get", &merge]);
        if known.is_ok_and(|known| known.code == Some(0)) {
            return;
        }
        for (name, value) in [
            (setting("remote"), self.remote.to_owned()),
            (merge, self.local()),
        ] {
            if let Err(error) = GIT.run(self.root, &["config", &name, &value]) {
                tracing::warn!(name: "work.no_upstream", branch = self.branch, why = %error, "work.no_upstream");
            }
        }
    }
}
