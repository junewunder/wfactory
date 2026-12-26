use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use lane::Git;
use os::DiskWalk;

use super::GIT_LIMIT;
use super::shown::{Item, Kind, Removal};
use super::state::{State, remove_folder};
use crate::backup::{BRANCHES, WF_REFS, one_a_line};
use crate::restore::REFS_SET_ASIDE;
use crate::update::BRANCHES as UPDATE_BRANCHES;

const BUILD_FOLDER: &str = "wf-build";
const KEEP_WORK: [&str; 5] = [
    BRANCHES,
    "refs/remotes/",
    "refs/tags/",
    "refs/stash",
    "refs/notes/",
];

#[derive(Debug, Default)]
pub(super) struct InGit {
    trees: Vec<PathBuf>,
    refs: BTreeMap<String, String>,
    build_folders: Vec<PathBuf>,
}

#[derive(Debug, Default)]
struct Tree {
    path: PathBuf,
    head: String,
    branch: Option<String>,
}

pub(super) fn common_dir(top: &Path) -> anyhow::Result<PathBuf> {
    git_dir(&Git::limited_to(GIT_LIMIT), top, "--git-common-dir")
}

fn git_dir(git: &Git<'_>, top: &Path, which: &str) -> anyhow::Result<PathBuf> {
    let found = PathBuf::from(git.run(top, &["rev-parse", "--path-format=absolute", which])?);
    Ok(found.canonicalize()?)
}

fn trees_of(git: &Git<'_>, main: &Path) -> anyhow::Result<Vec<Tree>> {
    let mut trees: Vec<Tree> = Vec::new();
    for line in git.run(main, &["worktree", "list", "--porcelain"])?.lines() {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key == "worktree" {
            let path = PathBuf::from(value);
            trees.push(Tree {
                path: path.canonicalize().unwrap_or(path),
                ..Tree::default()
            });
        } else if let Some(tree) = trees.last_mut() {
            match key {
                "HEAD" => value.clone_into(&mut tree.head),
                "branch" => tree.branch = Some(value.to_owned()),
                _ => {}
            }
        }
    }
    Ok(trees)
}

impl InGit {
    pub(super) fn look(
        git: &Git<'_>,
        main: &Path,
        state: &State,
        discarded: &BTreeSet<String>,
        shown: &mut Removal,
        disk: &mut DiskWalk,
    ) -> anyhow::Result<InGit> {
        let (inside, outside): (Vec<Tree>, Vec<Tree>) = trees_of(git, main)?
            .into_iter()
            .partition(|tree| tree.path.starts_with(&state.dir));
        let mut found = InGit {
            trees: inside.iter().map(|tree| tree.path.clone()).collect(),
            ..InGit::default()
        };
        let staying = found.pick_refs(git, main, state, &outside, shown)?;
        let mut known: BTreeSet<&str> = found
            .refs
            .keys()
            .map(|name| name.strip_prefix(BRANCHES).unwrap_or(name))
            .collect();
        let paths: Vec<String> = found
            .trees
            .iter()
            .map(|tree| tree.display().to_string())
            .collect();
        known.extend(paths.iter().map(String::as_str));
        if let Some(unknown) = discarded.iter().find(|name| !known.contains(name.as_str())) {
            anyhow::bail!(
                "removed nothing: --discard names {unknown}, which is no branch or work tree that remove would take away: name one as the answer without --yes does"
            );
        }
        let has_landed = |branch: &str| {
            state
                .branches
                .get(branch)
                .is_some_and(|unit| state.landed.contains(unit))
        };
        let lost = Lost {
            git,
            main,
            staying: &staying,
        };
        for (name, commit) in &found.refs {
            let branch = name.strip_prefix(BRANCHES).unwrap_or(name);
            let may_hold_work = name.starts_with(BRANCHES) || name.starts_with(REFS_SET_ASIDE);
            if may_hold_work && !has_landed(branch) && !discarded.contains(branch) {
                lost.note_commits(branch, commit, shown)?;
            }
        }
        for tree in &inside {
            let branch = tree
                .branch
                .as_deref()
                .map(|name| name.strip_prefix(BRANCHES).unwrap_or(name));
            let path = tree.path.display().to_string();
            let is_a_place_of_work = [lane::WORK_DIR, lane::OWN_WORK_DIR]
                .iter()
                .any(|place| tree.path.starts_with(state.dir.join(place)));
            let is_let_go = discarded.contains(&path)
                || branch.is_some_and(|branch| has_landed(branch) || discarded.contains(branch));
            if is_let_go || !tree.path.is_dir() || branch.is_none() && !is_a_place_of_work {
                continue;
            }
            if !tree.path.join(".git").exists() {
                shown.in_the_way.push(format!(
                    "the work tree {path} has lost its .git, so what it holds cannot be compared with its commits: give it up with --discard {path}"
                ));
                continue;
            }
            if branch.is_none() {
                lost.note_commits(&path, &tree.head, shown)?;
            }
            lost.note_what_is_not_committed(&path, branch, shown)?;
        }
        found.look_for_builds(git, main, &outside, shown, disk)?;
        found.list(state, shown);
        Ok(found)
    }

    fn pick_refs(
        &mut self,
        git: &Git<'_>,
        main: &Path,
        state: &State,
        outside: &[Tree],
        shown: &mut Removal,
    ) -> anyhow::Result<Vec<String>> {
        let listed = git.run(main, &["for-each-ref", "--format=%(objectname) %(refname)"])?;
        let mut staying = Vec::new();
        for (commit, name) in listed.lines().filter_map(|line| line.split_once(' ')) {
            let branch = name.strip_prefix(BRANCHES);
            let of_wf = [WF_REFS, REFS_SET_ASIDE]
                .iter()
                .any(|prefix| name.starts_with(prefix));
            let is_wfs_own = of_wf
                || branch.is_some_and(|branch| {
                    branch.starts_with(UPDATE_BRANCHES)
                        || branch.starts_with(tracker::BRANCH_PREFIX)
                            && state.branches.contains_key(branch)
                });
            let is_out = outside
                .iter()
                .find(|tree| tree.branch.as_deref() == Some(name));
            if is_wfs_own && is_out.is_none() {
                self.refs.insert(name.to_owned(), commit.to_owned());
                continue;
            }
            if let Some(branch) = branch {
                if let Some(tree) = is_out.filter(|_| is_wfs_own) {
                    shown.stays.push(format!(
                        "the branch {branch} is checked out in {}",
                        tree.path.display()
                    ));
                } else if branch.starts_with(tracker::BRANCH_PREFIX) {
                    shown.stays.push(format!(
                        "the branch {branch} is of no unit in this state, so it may be yours"
                    ));
                }
            }
            if KEEP_WORK.iter().any(|kept| name.starts_with(kept)) {
                staying.push(commit.to_owned());
            }
        }
        staying.extend(
            outside
                .iter()
                .filter(|tree| tree.branch.is_none())
                .map(|tree| tree.head.clone())
                .filter(|head| head.bytes().any(|digit| digit != b'0')),
        );
        Ok(staying)
    }

    fn look_for_builds(
        &mut self,
        git: &Git<'_>,
        main: &Path,
        outside: &[Tree],
        shown: &mut Removal,
        disk: &mut DiskWalk,
    ) -> anyhow::Result<()> {
        for tree in outside.iter().filter(|tree| tree.path.is_dir()) {
            let Ok(own) = git_dir(git, &tree.path, "--git-dir") else {
                continue;
            };
            let folder = own.join(BUILD_FOLDER);
            if !folder.is_dir() {
                continue;
            }
            if tree.path != main && crate::install::is_being_built(&tree.path) {
                shown.in_the_way.push(format!(
                    "the harness is being built in {}: wait for the build to end",
                    tree.path.display()
                ));
            }
            shown.items.push(Item {
                kind: Kind::BuildFolder,
                what: folder.display().to_string(),
                used: Some(disk.measure(&folder)),
            });
            self.build_folders.push(folder);
        }
        Ok(())
    }

    fn list(&self, state: &State, shown: &mut Removal) {
        for tree in &self.trees {
            shown.items.push(Item {
                kind: Kind::WorkTree,
                what: tree
                    .strip_prefix(&state.dir)
                    .unwrap_or(tree)
                    .display()
                    .to_string(),
                used: Some(DiskWalk::default().measure(tree)),
            });
        }
        for name in self.refs.keys() {
            let (kind, what) = match name.strip_prefix(BRANCHES) {
                Some(branch) => (Kind::Branch, branch),
                None => (Kind::Ref, name.as_str()),
            };
            shown.items.push(Item {
                kind,
                what: what.to_owned(),
                used: None,
            });
        }
    }

    pub(super) fn remove(&self, git: &Git<'_>, main: &Path) -> anyhow::Result<()> {
        for tree in &self.trees {
            if tree.is_dir() {
                remove_folder(tree)
                    .with_context(|| format!("cannot remove the work tree {}", tree.display()))?;
            }
            git.run(
                main,
                &[
                    "worktree",
                    "remove",
                    "--force",
                    "--force",
                    &tree.to_string_lossy(),
                ],
            )?;
        }
        if !self.refs.is_empty() {
            let gone = one_a_line(
                self.refs
                    .iter()
                    .map(|(name, commit)| format!("delete {name} {commit}")),
            );
            git.bytes(main, &["update-ref", "--stdin"], Some(gone.as_bytes()))
                .context("a branch or a ref of wf changed meanwhile: run it again")?;
        }
        for branch in self
            .refs
            .keys()
            .filter_map(|name| name.strip_prefix(BRANCHES))
        {
            let section = format!("branch.{branch}");
            let _most_have_none =
                git.ran(main, &["config", "--local", "--remove-section", &section])?;
        }
        for folder in &self.build_folders {
            std::fs::remove_dir_all(folder)
                .with_context(|| format!("cannot remove {}", folder.display()))?;
        }
        Ok(())
    }
}

struct Lost<'a> {
    git: &'a Git<'a>,
    main: &'a Path,
    staying: &'a [String],
}

impl Lost<'_> {
    fn note_commits(&self, name: &str, commit: &str, shown: &mut Removal) -> anyhow::Result<()> {
        let elsewhere = one_a_line(self.staying.iter().map(|commit| format!("^{commit}")));
        let printed = self.git.bytes(
            self.main,
            &["rev-list", "--count", commit, "--stdin"],
            Some(elsewhere.as_bytes()),
        )?;
        let count: u64 = String::from_utf8_lossy(&printed).trim().parse()?;
        if count > 0 {
            let commits = if count == 1 { "commit" } else { "commits" };
            shown.in_the_way.push(format!(
                "{name} holds {count} {commits} that are on no other branch: merge or push it, or give it up with --discard {name}"
            ));
        }
        Ok(())
    }

    fn note_what_is_not_committed(
        &self,
        path: &str,
        branch: Option<&str>,
        shown: &mut Removal,
    ) -> anyhow::Result<()> {
        let changed = self
            .git
            .run(Path::new(path), &["status", "--porcelain"])?
            .lines()
            .count();
        if changed > 0 {
            let files = if changed == 1 { "file" } else { "files" };
            let name = branch.unwrap_or(path);
            shown.in_the_way.push(format!(
                "the work tree {path} holds {changed} changed {files} that are not committed: commit them, or give them up with --discard {name}"
            ));
        }
        Ok(())
    }
}
