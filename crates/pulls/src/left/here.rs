use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use lane::{DEFAULT_GIT_LIMIT, Git, ListedTree, Repo, UnitsBranches, listed_trees};
use store::Store;
use wf::{Checkout, DATABASE_FILE, Timestamp};

const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);
const HEADS: &str = "refs/heads/";
const BRANCH_FIELDS: &str = "--format=%(objectname)%09%(committerdate:unix)%09%(upstream:remotename)%09%(upstream:remoteref)%09%(push:remotename)%09%(refname)";
const THIS_REPOSITORY: &str = ".";
const IS_IGNORED: &str = "!!";

pub struct Tree {
    pub path: PathBuf,
    pub commit: Option<String>,
    pub branch: Option<String>,
    pub is_main: bool,
    pub is_gone: bool,
    pub changed: Vec<String>,
    pub changed_at: Option<Timestamp>,
    pub ignored: Vec<String>,
}

pub struct Branch {
    pub name: String,
    pub commit: String,
    pub at: Timestamp,
    pub pushed_as: Option<String>,
    pub push_remote: Option<String>,
    pub follows_another_name: bool,
    pub is_base: bool,
}

impl Branch {
    pub fn names(&self) -> impl Iterator<Item = &str> {
        let elsewhere = self.pushed_as.as_deref();
        std::iter::once(self.name.as_str()).chain(elsewhere.filter(|name| *name != self.name))
    }
}

pub struct Unpushed {
    pub count: usize,
    pub last: Option<Timestamp>,
}

pub struct Here<'a> {
    pub root: &'a Path,
    pub repo: &'a Repo,
    pub main: PathBuf,
    pub branches: Vec<Branch>,
    pub trees: Vec<Tree>,
    pub units: UnitsBranches,
    pub branches_of_units: usize,
    pub trees_of_units: usize,
    pub has_a_remote: bool,
    pub unread: Vec<String>,
    bases: Vec<String>,
}

fn units_branches(state_dir: &Path, unread: &mut Vec<String>) -> UnitsBranches {
    let database = state_dir.join(DATABASE_FILE);
    if !database.is_file() {
        return UnitsBranches::default();
    }
    let known = Store::open_to_read(&database)
        .map_err(anyhow::Error::from)
        .and_then(|store| Ok(UnitsBranches::in_store(&store)?));
    known.unwrap_or_else(|error| {
        unread.push(format!(
            "the factory's own list of its units' branches, so one of theirs may be listed here: {error:#}"
        ));
        UnitsBranches::default()
    })
}

fn seconds(text: &str) -> anyhow::Result<Timestamp> {
    Ok(Timestamp::from_second(text.trim().parse()?)?)
}

fn branch(line: &str, base: &str) -> anyhow::Result<Branch> {
    let mut fields = line.split('\t');
    let mut next = || {
        fields
            .next()
            .context("git left out a field of a branch it listed")
    };
    let (commit, at) = (next()?, next()?);
    let (upstream_remote, upstream) = (next()?, next()?);
    let (push_remote, full_name) = (next()?, next()?);
    let name = full_name.strip_prefix(HEADS).unwrap_or(full_name);
    let is_base = name == base;
    Ok(Branch {
        name: name.to_owned(),
        commit: commit.to_owned(),
        at: seconds(at)?,
        pushed_as: upstream
            .strip_prefix(HEADS)
            .filter(|_| upstream_remote != THIS_REPOSITORY)
            .filter(|upstream| *upstream != base || is_base)
            .map(str::to_owned),
        push_remote: (!["", THIS_REPOSITORY].contains(&push_remote))
            .then(|| push_remote.to_owned()),
        follows_another_name: !["", full_name].contains(&upstream),
        is_base,
    })
}

struct Contents {
    changed: Vec<PathBuf>,
    ignored: Vec<PathBuf>,
}

fn contents(tree: &Path, others: &[PathBuf]) -> anyhow::Result<Contents> {
    let args = [
        "--no-optional-locks",
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
    ];
    let status = GIT.bytes(tree, &args, None)?;
    let mut found = Contents {
        changed: Vec::new(),
        ignored: Vec::new(),
    };
    let mut entries = status.split(|byte| *byte == 0);
    while let Some(entry) = entries.next() {
        let Some((how, path)) = entry.split_at_checked(2) else {
            continue;
        };
        if how.iter().any(|change| matches!(change, b'R' | b'C')) {
            entries.next();
        }
        let path = PathBuf::from(OsStr::from_bytes(path.strip_prefix(b" ").unwrap_or(path)));
        if others.contains(&tree.join(&path)) {
            continue;
        }
        match how == IS_IGNORED.as_bytes() {
            true => found.ignored.push(path),
            false => found.changed.push(path),
        }
    }
    Ok(found)
}

fn last_written(tree: &Path, paths: &[PathBuf]) -> Option<Timestamp> {
    paths
        .iter()
        .filter_map(|path| tree.join(path).symlink_metadata().ok()?.modified().ok())
        .filter_map(|at| Timestamp::try_from(at).ok())
        .max()
}

fn shown(paths: Vec<PathBuf>) -> Vec<String> {
    paths
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

fn tree(listed: ListedTree, others: &[PathBuf], unread: &mut Vec<String>) -> Tree {
    let nothing = Contents {
        changed: Vec::new(),
        ignored: Vec::new(),
    };
    let contents = match listed.is_gone {
        true => nothing,
        false => contents(&listed.path, others).unwrap_or_else(|error| {
            unread.push(format!(
                "what is not committed in {}: {error:#}",
                listed.path.display()
            ));
            nothing
        }),
    };
    Tree {
        changed_at: last_written(&listed.path, &contents.changed),
        changed: shown(contents.changed),
        ignored: shown(contents.ignored),
        path: listed.path,
        commit: listed.commit,
        branch: listed.branch,
        is_main: listed.is_main,
        is_gone: listed.is_gone,
    }
}

impl<'a> Here<'a> {
    pub fn read(checkout: &Checkout<'a>) -> anyhow::Result<Here<'a>> {
        let (root, repo) = (checkout.root, &checkout.starting.repo);
        let mut unread = Vec::new();
        let units = units_branches(checkout.state_dir, &mut unread);
        let bases = [
            format!("refs/remotes/{}/{}", repo.remote, repo.branch),
            format!("{HEADS}{}", repo.branch),
        ];
        let mut there = Vec::new();
        for base in bases {
            let args = ["rev-parse", "--verify", "--quiet", &base];
            if GIT.ran(root, &args)?.code == Some(0) {
                there.push(base);
            }
        }
        let listed = GIT.run(root, &["for-each-ref", BRANCH_FIELDS, HEADS])?;
        let mut branches = Vec::new();
        let mut of_units = Vec::new();
        for line in listed.lines() {
            let branch = branch(line, &repo.branch)?;
            match units.has(root, &there, &branch.name, &branch.commit)? {
                true => of_units.push(branch.name),
                false => branches.push(branch),
            }
        }
        let all = listed_trees(root, checkout.state_dir)?;
        let main = all.iter().find(|tree| tree.is_main);
        let main = main.map_or_else(|| root.to_path_buf(), |main| main.path.clone());
        let places: Vec<PathBuf> = all.iter().map(|tree| tree.path.clone()).collect();
        let is_a_units = |tree: &ListedTree| {
            let on = tree.branch.as_ref();
            tree.is_of_wf || !tree.is_main && on.is_some_and(|branch| of_units.contains(branch))
        };
        let (theirs, own): (Vec<_>, Vec<_>) = all.into_iter().partition(is_a_units);
        let trees = own
            .into_iter()
            .filter(|listed| !listed.is_bare)
            .map(|listed| tree(listed, &places, &mut unread))
            .collect();
        Ok(Here {
            root,
            repo,
            main,
            branches,
            trees,
            units,
            branches_of_units: of_units.len(),
            trees_of_units: theirs.len(),
            has_a_remote: !GIT.run(root, &["remote"])?.is_empty(),
            unread,
            bases: there,
        })
    }

    pub fn tree_on(&self, branch: &str) -> Option<&Tree> {
        self.trees
            .iter()
            .find(|tree| tree.branch.as_deref() == Some(branch))
    }

    pub fn unpushed(&self, commit: &str, also_on: &[&str]) -> anyhow::Result<Unpushed> {
        let mut args = vec![
            "rev-list",
            "--ignore-missing",
            "--timestamp",
            commit,
            "--not",
            "--remotes",
        ];
        args.extend(also_on);
        let listed = GIT.run(self.root, &args)?;
        let mut unpushed = Unpushed {
            count: 0,
            last: None,
        };
        for line in listed.lines() {
            let (at, _) = line.split_once(' ').unwrap_or((line, ""));
            unpushed.count += 1;
            unpushed.last = unpushed.last.max(Some(seconds(at)?));
        }
        Ok(unpushed)
    }

    pub fn is_within(&self, commit: &str, other: &str) -> anyhow::Result<bool> {
        let args = ["merge-base", "--is-ancestor", commit, other];
        Ok(GIT.ran(self.root, &args)?.code == Some(0))
    }

    pub fn is_on_the_base(&self, commit: &str) -> anyhow::Result<bool> {
        for base in &self.bases {
            if self.is_within(commit, base)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn the_base_has_all_it_changes(&self, commit: &str) -> anyhow::Result<bool> {
        for base in &self.bases {
            if self.has_all_it_changes(base, commit)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn has_all_it_changes(&self, base: &str, commit: &str) -> anyhow::Result<bool> {
        let from = GIT.ran(self.root, &["merge-base", base, commit])?;
        if from.code != Some(0) {
            return Ok(false);
        }
        let files = |of: &str| GIT.run(self.root, &["rev-parse", &format!("{of}^{{tree}}")]);
        if files(from.stdout.trim())? == files(commit)? {
            return Ok(false);
        }
        let merged = GIT.ran(self.root, &["merge-tree", "--write-tree", base, commit])?;
        Ok(merged.code == Some(0) && merged.stdout.trim() == files(base)?)
    }

    pub fn committed_at(&self, commit: &str) -> anyhow::Result<Timestamp> {
        seconds(&GIT.run(self.root, &["log", "-1", "--format=%ct", commit])?)
    }

    pub fn url_of(&self, remote: &str) -> Option<String> {
        let args = ["remote", "get-url", "--push", remote];
        let named = GIT.ran(self.root, &args).ok()?;
        (named.code == Some(0)).then(|| named.stdout.trim().to_owned())
    }

    pub fn published_as<'b>(&self, branch: &'b Branch) -> anyhow::Result<&'b str> {
        let name = branch.name.as_str();
        let Some(followed) = branch.pushed_as.as_deref() else {
            return Ok(name);
        };
        let own = format!("refs/remotes/{}/{name}", self.push_remote(branch));
        let args = ["rev-parse", "--verify", "--quiet", &own];
        Ok(match GIT.ran(self.root, &args)?.code {
            Some(0) => name,
            _ => followed,
        })
    }

    pub fn push_remote(&self, branch: &Branch) -> String {
        let configured = self.repo.fork.as_ref().or(branch.push_remote.as_ref());
        configured.unwrap_or(&self.repo.remote).clone()
    }
}
