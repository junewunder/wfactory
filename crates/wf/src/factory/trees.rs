use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use lane::{BUILDS_GO_AFTER, Cleaned, Tree, TreeFate, Trees, age_in_words};
use os::DiskUse;
use serde::Serialize;
use store::Store;

use super::Factory;
use crate::cli::TreesCommand;
use crate::commands::DATABASE_FILE;
use crate::disk_usage::in_words;
use crate::output::{Output, Render};

const SHORT_COMMIT: usize = 9;

#[derive(Debug, Serialize)]
pub(super) struct TreesShown {
    #[serde(skip)]
    now: Timestamp,
    default_branch: String,
    builds_named: bool,
    total: DiskUse,
    trees: Vec<Tree>,
}

#[derive(Debug, Serialize)]
pub(super) struct CleanedShown {
    cleaning: bool,
    bytes: u64,
    trees: Vec<Cleaned>,
}

impl Factory {
    pub fn builds_make_again(mut self, ignored: lane::MadeAgain) -> Factory {
        self.builds_make_again = Some(ignored);
        self
    }

    pub(super) fn trees(
        &self,
        command: Option<&TreesCommand>,
        state_dir: &Path,
        now: Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let root = crate::logging::main_checkout()
            .context("trees asks git for the work trees of a repository, so run it inside one")?;
        let Some(TreesCommand::Clean { yes }) = command else {
            out.show(&self.trees_listed(&root, state_dir, now)?)?;
            return Ok(ExitCode::SUCCESS);
        };
        let shown = self.trees_cleaned(&root, *yes, state_dir, now)?;
        out.show(&shown)?;
        Ok(if shown.trees.iter().any(|one| one.failed.is_some()) {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        })
    }

    fn with_trees<T>(
        &self,
        root: &Path,
        state_dir: &Path,
        now: Timestamp,
        work: impl FnOnce(&Trees<'_>) -> Result<T, lane::Error>,
    ) -> anyhow::Result<T> {
        let database = state_dir.join(DATABASE_FILE);
        let store = Store::open_to_read(&database)
            .with_context(|| format!("cannot read the state at {}", database.display()))?;
        Ok(work(&Trees {
            store: &store,
            state_dir,
            repo: &self.repo(root.to_path_buf()),
            made_again: self.builds_make_again.as_ref(),
            git_limit: lane::DEFAULT_GIT_LIMIT,
            now,
        })?)
    }

    pub(super) fn trees_listed(
        &self,
        root: &Path,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<TreesShown> {
        let trees = self.with_trees(root, state_dir, now, |trees| trees.list())?;
        let mut total = DiskUse::default();
        for tree in &trees {
            total.add(&tree.size);
        }
        Ok(TreesShown {
            now,
            default_branch: self.branch.clone(),
            builds_named: self.builds_make_again.is_some(),
            total,
            trees,
        })
    }

    pub(super) fn trees_cleaned(
        &self,
        root: &Path,
        yes: bool,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<CleanedShown> {
        let trees = if yes {
            self.with_trees(root, state_dir, now, |trees| trees.clean())?
        } else {
            self.with_trees(root, state_dir, now, |trees| trees.list())?
                .into_iter()
                .map(Cleaned::not_yet)
                .collect()
        };
        Ok(CleanedShown {
            cleaning: yes,
            bytes: trees.iter().map(|one| one.bytes_freed).sum(),
            trees,
        })
    }
}

fn size(tree: &Tree) -> String {
    if tree.gone {
        String::from("gone")
    } else {
        in_words(&tree.size)
    }
}

fn where_it_stands(tree: &Tree, default_branch: &str) -> String {
    let at = match (&tree.branch, &tree.commit) {
        (Some(branch), _) => format!("branch {branch}"),
        (None, Some(commit)) => format!("commit {}", &commit[..commit.len().min(SHORT_COMMIT)]),
        (None, None) => return String::from("no commit"),
    };
    match tree.in_default_branch {
        Some(true) => format!("{at}, in {default_branch}"),
        Some(false) => format!("{at}, not in {default_branch}"),
        None => format!("{at}, unknown whether in {default_branch}"),
    }
}

fn last_session(tree: &Tree, now: Timestamp) -> String {
    match &tree.last_session {
        None => String::from("no session on record"),
        Some(session) if session.open => format!("a session of {} is open", session.app),
        Some(session) => format!(
            "last session {} ago",
            age_in_words(now.duration_since(session.last_heard))
        ),
    }
}

impl TreesShown {
    fn one(&self, tree: &Tree) -> String {
        let mut text = format!(
            "{}: {}, {} uncommitted, {}, {}\n",
            tree.path.display(),
            size(tree),
            tree.uncommitted.len(),
            where_it_stands(tree, &self.default_branch),
            last_session(tree, self.now),
        );
        for held in &tree.holds {
            text.push_str(&format!("  holds {held}\n"));
        }
        for ignored in &tree.builds {
            text.push_str(&format!("  build {ignored}\n"));
        }
        for ignored in &tree.other_ignored {
            text.push_str(&format!("  ignored {ignored}\n"));
        }
        text.push_str(&format!("  {}\n", verdict(tree)));
        text
    }
}

fn verdict(tree: &Tree) -> String {
    let does = match tree.fate {
        TreeFate::Goes => "can go",
        TreeFate::LosesItsBuilds => "its builds can go",
        TreeFate::Stays => "stays",
    };
    format!("{does}: {}", tree.because)
}

impl Render for TreesShown {
    fn human(&self) -> String {
        let mut text = format!(
            "{} in {} work trees\n",
            in_words(&self.total),
            self.trees.len()
        );
        for tree in &self.trees {
            text.push_str(&self.one(tree));
        }
        if !self.builds_named {
            text.push_str("The factory names no ignored files that a build makes again (Factory::builds_make_again), so trees clean deletes none and keeps each tree that has some.\n");
        }
        text
    }
}

impl CleanedShown {
    fn line(one: &Cleaned) -> String {
        let tree = &one.tree;
        let because = &tree.because;
        let builds: Vec<String> = tree.builds.iter().map(ToString::to_string).collect();
        let (path, builds) = (tree.path.display(), builds.join(", "));
        match tree.fate {
            TreeFate::Goes => format!("  {path} ({}): {because}\n", size(tree)),
            TreeFate::LosesItsBuilds => format!("  {path}: {builds}, since {because}\n"),
            TreeFate::Stays => {
                let holds = if tree.holds.is_empty() {
                    String::new()
                } else {
                    format!(" (holds {})", tree.holds.join("; "))
                };
                format!("  {path}: {because}{holds}\n")
            }
        }
    }

    fn part(&self, says: &str, which: impl Fn(&Cleaned) -> bool) -> String {
        let lines: String = self
            .trees
            .iter()
            .filter(|one| one.failed.is_none() && which(one))
            .map(CleanedShown::line)
            .collect();
        if lines.is_empty() {
            lines
        } else {
            format!("{says}\n{lines}")
        }
    }
}

impl Render for CleanedShown {
    fn human(&self) -> String {
        let (goes, loses) = if self.cleaning {
            ("removed:", "deleted the builds in:")
        } else {
            ("would remove:", "would delete the builds in:")
        };
        let fate = |fate: TreeFate| move |one: &Cleaned| one.tree.fate == fate;
        let mut text = [
            self.part(goes, fate(TreeFate::Goes)),
            self.part(loses, fate(TreeFate::LosesItsBuilds)),
            self.part("stays:", fate(TreeFate::Stays)),
        ]
        .concat();
        let failed: String = self
            .trees
            .iter()
            .filter_map(|one| {
                let why = one.failed.as_ref()?;
                Some(format!("  {}: {why}\n", one.tree.path.display()))
            })
            .collect();
        if !failed.is_empty() {
            text.push_str(&format!("not finished:\n{failed}"));
        }
        let bytes = jobs::bytes_in_words(self.bytes);
        text.push_str(&if self.cleaning {
            format!("freed {bytes}\n")
        } else {
            format!(
                "{bytes} in all; nothing is removed without --yes, which looks at each tree again first. Builds go after {} without a session\n",
                age_in_words(BUILDS_GO_AFTER)
            )
        });
        text
    }
}
