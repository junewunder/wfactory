use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};
use lane::{PersonsTrees, hold_trees};
use wf::Checkout;

use crate::host::plain_git::GIT;
use crate::host::plain_git::described::Description;
use crate::host::plain_git::trees::{WorkTrees, not_committed};

const TREE: &str = "merged";
const LOCK: &str = "merging";

pub struct Scratch<'c> {
    checkout: &'c Checkout<'c>,
    pub tree: PathBuf,
    _held: File,
}

impl<'c> Scratch<'c> {
    pub fn held(checkout: &'c Checkout<'c>, of: &Description) -> anyhow::Result<Scratch<'c>> {
        let file = of.folder.join(LOCK);
        let held = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&file)
            .with_context(|| format!("cannot open {}", file.display()))?;
        match held.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                bail!("another call is merging this branch now: call merge again once it is done")
            }
            Err(TryLockError::Error(error)) => {
                return Err(error).with_context(|| format!("cannot lock {}", file.display()));
            }
        }
        Ok(Scratch {
            checkout,
            tree: of.folder.join(TREE),
            _held: held,
        })
    }

    fn is_a_work_tree(&self) -> bool {
        self.tree.join(".git").is_file() && GIT.head(&self.tree).is_ok()
    }

    pub fn holds(&self, base_tip: &str, head: &str) -> anyhow::Result<Option<String>> {
        if !self.is_a_work_tree() {
            return Ok(None);
        }
        let listed = GIT.run(
            &self.tree,
            &["rev-list", "--parents", "--max-count=1", "HEAD"],
        )?;
        let mut commits = listed.split(' ');
        let merge = commits.next().unwrap_or_default().to_owned();
        Ok(commits.eq([base_tip, head]).then_some(merge))
    }

    pub fn takes(&self, commit: &str) -> anyhow::Result<()> {
        let root = self.checkout.root;
        let held = hold_trees(self.checkout.state_dir)?;
        if self.is_a_work_tree() {
            GIT.restore(&self.tree, commit)?;
        } else {
            self.taken_away()?;
            let shown = self.tree.to_string_lossy();
            GIT.run(root, &["worktree", "add", "-q", "--detach", &shown, commit])?;
        }
        let main = WorkTrees::listed(&held, root)?.main()?.to_path_buf();
        drop(held);
        PersonsTrees {
            main: &main,
            state_dir: self.checkout.state_dir,
            prepare: self.checkout.starting.prepare,
        }
        .prepare(&self.tree)?;
        self.holds_the_merge_alone("preparing it")
    }

    pub fn holds_the_merge_alone(&self, after: &str) -> anyhow::Result<()> {
        let changed = not_committed(&self.tree)?;
        ensure!(
            changed.is_empty(),
            "nothing was merged, since {after} changed files in the work tree the merge is checked in, {}, so a pass there would say nothing of the merge: have git ignore what is made there, or leave these files alone: {}",
            self.tree.display(),
            changed.into_iter().collect::<Vec<_>>().join(", ")
        );
        Ok(())
    }

    fn taken_away(&self) -> anyhow::Result<()> {
        let shown = self.tree.to_string_lossy();
        let args = ["worktree", "remove", "--force", &shown];
        if self.tree.exists() && GIT.ran(self.checkout.root, &args)?.code != Some(0) {
            remove(&self.tree)?;
        }
        GIT.run(self.checkout.root, &["worktree", "prune"])?;
        Ok(())
    }

    pub fn leaves(self) -> anyhow::Result<()> {
        let _held = hold_trees(self.checkout.state_dir)?;
        self.taken_away()
    }
}

fn remove(tree: &Path) -> anyhow::Result<()> {
    if tree.exists() {
        std::fs::remove_dir_all(tree)
            .with_context(|| format!("cannot remove {}", tree.display()))?;
    }
    Ok(())
}
