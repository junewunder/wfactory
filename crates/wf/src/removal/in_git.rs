use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use lane::Git;
use os::DiskWalk;

use super::GIT_LIMIT;
use super::shown::{Item, Kind, Removal};
use super::state::{State, remove_folder};
use crate::backup::{BRANCHES, KEPT_REFS, WF_REFS, one_a_line};
use crate::restore::REFS_SET_ASIDE;
use crate::update::{BRANCHES as UPDATE_BRANCHES, TREE, UPDATES_DIR};

const BUILD_FOLDER: &str = "wf-build";
const NAMED_OF_A_COPY: usize = 3;
const PLACES_OF_TREES: [&str; 5] = [
    lane::WORK_DIR,
    lane::LANDING_DIR,
    lane::BASE_DIR,
    lane::OWN_WORK_DIR,
    UPDATES_DIR,
];
const KEEP_WORK: [&str; 5] = [
    BRANCHES,
    "refs/remotes/",
    "refs/tags/",
    "refs/stash",
    "refs/notes/",
];

#[derive(Debug, Default)]
pub(super) struct InGit {
    trees: Vec<Tree>,
    not_listed: Vec<PathBuf>,
    refs: BTreeMap<String, String>,
    build_folders: Vec<PathBuf>,
}

#[derive(Debug, Default)]
struct Tree {
    path: PathBuf,
    moved_to: Option<PathBuf>,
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

impl Tree {
    fn place(&self) -> &Path {
        self.moved_to.as_ref().unwrap_or(&self.path)
    }

    fn branch(&self) -> Option<&str> {
        let name = self.branch.as_deref()?;
        Some(name.strip_prefix(BRANCHES).unwrap_or(name))
    }
}

fn where_it_moved_with(state_dir: &Path, recorded: &Path) -> Option<PathBuf> {
    if recorded.starts_with(state_dir) {
        return None;
    }
    let below = recorded.ancestors().skip(1).find_map(|former| {
        let below = recorded.strip_prefix(former).ok()?;
        let is_a_place = PLACES_OF_TREES.iter().any(|place| below.starts_with(place));
        let is_former = former.file_name() == state_dir.file_name() && !former.exists();
        (is_a_place && is_former).then_some(below)
    })?;
    Some(state_dir.join(below))
}

fn folders_in(folder: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut folders = Vec::new();
    if folder.is_symlink() || !folder.is_dir() {
        return Ok(folders);
    }
    let cannot = || format!("cannot read {}", folder.display());
    for entry in std::fs::read_dir(folder).with_context(cannot)? {
        let entry = entry.with_context(cannot)?;
        if entry.file_type().with_context(cannot)?.is_dir() {
            folders.push(entry.path());
        }
    }
    folders.sort();
    Ok(folders)
}

fn is_empty(folder: &Path) -> bool {
    std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none())
}

fn folders_with_files(
    folder: &Path,
    is_listed: &dyn Fn(&Path) -> bool,
    found: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    for below in folders_in(folder)? {
        if is_listed(&below) {
            continue;
        }
        let is_only_a_part_of_a_name = std::fs::read_dir(&below).is_ok_and(|entries| {
            entries
                .flatten()
                .all(|entry| entry.path().is_dir() && entry.file_name() != ".git")
        });
        if is_only_a_part_of_a_name {
            folders_with_files(&below, is_listed, found)?;
        } else {
            found.push(below);
        }
    }
    Ok(())
}

fn trees_git_does_not_list(state_dir: &Path, listed: &[&Tree]) -> anyhow::Result<Vec<PathBuf>> {
    let is_listed = |folder: &Path| listed.iter().any(|tree| tree.path == folder);
    let mut found = folders_in(&state_dir.join(lane::WORK_DIR))?;
    found.extend(
        folders_in(&state_dir.join(UPDATES_DIR))?
            .into_iter()
            .map(|update| update.join(TREE))
            .filter(|tree| tree.is_dir()),
    );
    found.retain(|folder| !is_listed(folder) && !is_empty(folder));
    folders_with_files(&state_dir.join(lane::OWN_WORK_DIR), &is_listed, &mut found)?;
    Ok(found)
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
            .map(|tree| Tree {
                moved_to: where_it_moved_with(&state.dir, &tree.path),
                ..tree
            })
            .partition(|tree| tree.place().starts_with(&state.dir));
        let listed: Vec<&Tree> = inside.iter().chain(&outside).collect();
        let mut found = InGit {
            not_listed: trees_git_does_not_list(&state.dir, &listed)?,
            ..InGit::default()
        };
        let mut staying = found.pick_refs(git, main, state, &outside, shown)?;
        staying.extend(those_there(git, main, &state.landed)?);
        found.trees = inside;
        found.refuse_unknown(discarded)?;
        let lost = Lost {
            git,
            main,
            staying: &staying,
        };
        for (name, commit) in &found.refs {
            let branch = name.strip_prefix(BRANCHES).unwrap_or(name);
            if discarded.contains(branch) {
                continue;
            }
            if name.starts_with(KEPT_REFS) {
                lost.note_a_copy(name, commit, shown)?;
            } else if name.starts_with(BRANCHES) || name.starts_with(REFS_SET_ASIDE) {
                lost.note_commits(branch, commit, shown)?;
            }
        }
        let is_let_go = |place: &Path, branch: Option<&str>| {
            discarded.contains(&*place.to_string_lossy())
                || branch.is_some_and(|branch| discarded.contains(branch))
        };
        for tree in &found.trees {
            let (place, branch) = (tree.place(), tree.branch());
            let is_a_place_of_work = [lane::WORK_DIR, lane::OWN_WORK_DIR]
                .iter()
                .any(|work| place.starts_with(state.dir.join(work)));
            if is_let_go(place, branch) || branch.is_none() && !is_a_place_of_work {
                continue;
            }
            let path = place.display().to_string();
            if branch.is_none() {
                lost.note_commits(&path, &tree.head, shown)?;
            }
            if tree.moved_to.is_some() || !place.is_dir() {
                continue;
            }
            if place.join(".git").exists() {
                lost.note_what_is_not_committed(&path, branch, shown)?;
            } else {
                shown.in_the_way.push(format!(
                    "the work tree {path} has lost its .git, so what it holds cannot be compared with its commits: give it up with --discard {path}"
                ));
            }
        }
        for folder in &found.not_listed {
            let its_record = found.trees.iter().find(|tree| tree.place() == folder);
            if !is_let_go(folder, its_record.and_then(Tree::branch)) {
                let path = folder.display();
                shown.in_the_way.push(format!(
                    "git does not list the work tree {path}, so what it holds cannot be compared with its commits: if the repository was moved, `git worktree repair {}` has git find it again, or give it up with --discard {path}",
                    lane::shell_join(&[folder.display().to_string()])
                ));
            }
        }
        found.look_for_builds(git, main, &outside, shown, disk)?;
        found.list(state, shown);
        Ok(found)
    }

    fn refuse_unknown(&self, discarded: &BTreeSet<String>) -> anyhow::Result<()> {
        let known: BTreeSet<Cow<'_, str>> = self
            .refs
            .keys()
            .map(|name| Cow::from(name.strip_prefix(BRANCHES).unwrap_or(name)))
            .chain(self.places().map(Path::to_string_lossy))
            .collect();
        if let Some(unknown) = discarded.iter().find(|name| !known.contains(name.as_str())) {
            anyhow::bail!(
                "removed nothing: --discard names {unknown}, which is no branch, work tree or copy that remove would take away: name one as the answer without --yes does"
            );
        }
        Ok(())
    }

    fn places(&self) -> impl Iterator<Item = &Path> {
        let listed = self.trees.iter().map(Tree::place);
        let not_listed = self.not_listed.iter().map(PathBuf::as_path);
        listed
            .filter(|place| !self.not_listed.iter().any(|other| other == place))
            .chain(not_listed)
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
        for tree in self.places() {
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
        for tree in self.trees.iter().map(|tree| &tree.path) {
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

fn those_there(git: &Git<'_>, main: &Path, commits: &[String]) -> anyhow::Result<Vec<String>> {
    if commits.is_empty() {
        return Ok(Vec::new());
    }
    let there = git.bytes(
        main,
        &["rev-list", "--no-walk", "--ignore-missing", "--stdin"],
        Some(one_a_line(commits).as_bytes()),
    )?;
    Ok(String::from_utf8_lossy(&there)
        .lines()
        .map(str::to_owned)
        .collect())
}

fn on_no_other_branch(count: u64) -> String {
    let commits = if count == 1 { "commit" } else { "commits" };
    format!("{count} {commits} that are on no other branch")
}

struct Lost<'a> {
    git: &'a Git<'a>,
    main: &'a Path,
    staying: &'a [String],
}

impl Lost<'_> {
    fn commits_only_in(&self, commit: &str) -> anyhow::Result<u64> {
        let elsewhere = one_a_line(self.staying.iter().map(|commit| format!("^{commit}")));
        let printed = self.git.bytes(
            self.main,
            &["rev-list", "--count", commit, "--stdin"],
            Some(elsewhere.as_bytes()),
        )?;
        Ok(String::from_utf8_lossy(&printed).trim().parse()?)
    }

    fn note_commits(&self, name: &str, commit: &str, shown: &mut Removal) -> anyhow::Result<()> {
        let count = self.commits_only_in(commit)?;
        if count > 0 {
            shown.in_the_way.push(format!(
                "{name} holds {}: merge or push it, or give it up with --discard {name}",
                on_no_other_branch(count)
            ));
        }
        Ok(())
    }

    fn note_a_copy(&self, name: &str, commit: &str, shown: &mut Removal) -> anyhow::Result<()> {
        let listed = self.git.bytes(
            self.main,
            &["ls-tree", "-r", "-z", "--name-only", "--full-tree", commit],
            None,
        )?;
        let listed = String::from_utf8_lossy(&listed);
        let files: BTreeSet<&str> = listed
            .split_terminator('\0')
            .filter_map(|path| path.split_once('/'))
            .map(|(_, file)| file)
            .collect();
        let mut holds: Vec<String> = files
            .iter()
            .take(NAMED_OF_A_COPY)
            .map(ToString::to_string)
            .collect();
        match files.len().saturating_sub(NAMED_OF_A_COPY) {
            0 => {}
            1 => holds.push(String::from("1 more file")),
            more => holds.push(format!("{more} more files")),
        }
        let besides_the_copy = self.commits_only_in(commit)?.saturating_sub(1);
        if besides_the_copy > 0 {
            holds.push(on_no_other_branch(besides_the_copy));
        }
        if !holds.is_empty() {
            let id = name.strip_prefix(KEPT_REFS).unwrap_or(name);
            shown.in_the_way.push(format!(
                "{name} is wf's copy of work a git command discarded, and holds {}: get it back with the factory's `kept restore {id}`, then give the copy up with --discard {name}",
                holds.join(", ")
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
            .run(
                Path::new(path),
                &["status", "--porcelain", "--untracked-files=normal"],
            )?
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
