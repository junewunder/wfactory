use std::collections::BTreeMap;
use std::path::Path;

use anyhow::bail;
use lane::{
    BranchTree, BranchTrees, DEFAULT_GIT_LIMIT, Git, TreeKept, TreesOnBranch, a_session_started,
};
use store::Store;
use tracker::BRANCH_PREFIX;
use wf::Checkout;

use crate::branch::{DEFAULT_REMOTE, repository_at};
use crate::done::asked::Merged;

const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);
const HEADS: &str = "refs/heads/";
const THIS_REPOSITORY: &str = ".";
const SHORT_COMMIT: usize = 9;
const NAMED_AT_MOST: usize = 5;

pub fn short(commit: &str) -> &str {
    commit.get(..SHORT_COMMIT).unwrap_or(commit)
}

pub fn some_of(names: &[String]) -> String {
    let named = names[..names.len().min(NAMED_AT_MOST)].join(", ");
    match names.len().saturating_sub(NAMED_AT_MOST) {
        0 => named,
        more => format!("{named} and {more} more"),
    }
}

pub fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+:@%".contains(c);
    match !word.is_empty() && word.chars().all(plain) {
        true => word.to_owned(),
        false => format!("'{}'", word.replace('\'', r"'\''")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    Fetch,
    Push,
}

#[derive(Debug, Clone)]
pub struct Remote {
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct OnRemote {
    pub remote: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct LocalBranch {
    pub name: String,
    pub tip: String,
    pub on_remotes: Vec<OnRemote>,
    pub number: Option<u64>,
}

pub enum Brought {
    WasThere,
    To(String),
    Not(String),
}

pub struct Here<'h> {
    trees: BranchTrees<'h>,
    on_remotes: BTreeMap<(String, Side), BTreeMap<String, String>>,
}

fn lines(root: &Path, args: &[&str]) -> anyhow::Result<Vec<String>> {
    let ran = GIT.ran(root, args)?;
    let said = if ran.code == Some(0) { &ran.stdout } else { "" };
    Ok(said.lines().map(str::to_owned).collect())
}

fn names(url: &str, repository: &str) -> bool {
    repository_at(url)
        .is_some_and(|(owner, name)| format!("{owner}/{name}").eq_ignore_ascii_case(repository))
}

impl<'h> Here<'h> {
    pub fn of(checkout: &Checkout<'h>, store: Option<&'h Store>) -> Here<'h> {
        Here {
            trees: BranchTrees {
                root: checkout.root,
                state_dir: checkout.state_dir,
                store,
                git_limit: DEFAULT_GIT_LIMIT,
            },
            on_remotes: BTreeMap::new(),
        }
    }

    pub fn root(&self) -> &'h Path {
        self.trees.root
    }

    pub fn state_dir(&self) -> &'h Path {
        self.trees.state_dir
    }

    fn git(&self, args: &[&str]) -> anyhow::Result<String> {
        Ok(GIT.run(self.root(), args)?)
    }

    fn commit_of(&self, rev: &str) -> anyhow::Result<Option<String>> {
        let commit = format!("{rev}^{{commit}}");
        let args = ["rev-parse", "--verify", "--quiet", &commit];
        Ok(lines(self.root(), &args)?.into_iter().next())
    }

    pub fn tip_here(&self, branch: &str) -> anyhow::Result<Option<String>> {
        self.commit_of(&format!("{HEADS}{branch}"))
    }

    pub fn branches(&self) -> anyhow::Result<Vec<LocalBranch>> {
        let asked = [
            "config",
            "-z",
            "--get-regexp",
            r"^branch\..*\.(merge|remote)$",
        ];
        let settings = GIT.ran(self.root(), &asked)?.stdout;
        let settings: BTreeMap<&str, &str> = settings
            .split('\0')
            .filter_map(|entry| entry.split_once('\n'))
            .collect();
        let set = |branch: &str, what: &str| {
            let key = format!("branch.{branch}.{what}");
            settings.get(key.as_str()).copied()
        };
        let listed = self.git(&[
            "for-each-ref",
            "--format=%(objectname) %(refname:lstrip=2) %(push:remotename)",
            "refs/heads",
        ])?;
        Ok(listed
            .lines()
            .filter_map(|line| {
                let mut fields = line.splitn(3, ' ');
                let (tip, name) = (fields.next()?, fields.next()?);
                let remote = fields.next().filter(|remote| !remote.is_empty());
                let merge = set(name, "merge").unwrap_or_default();
                let number = merge
                    .strip_prefix("refs/pull/")
                    .and_then(|merge| merge.strip_suffix("/head"));
                let upstream = set(name, "remote")
                    .filter(|remote| *remote != THIS_REPOSITORY)
                    .zip(merge.strip_prefix(HEADS));
                let on_remotes = [(remote.unwrap_or(DEFAULT_REMOTE), name)]
                    .into_iter()
                    .chain(upstream)
                    .map(|(remote, name)| OnRemote {
                        remote: remote.to_owned(),
                        name: name.to_owned(),
                    });
                Some(LocalBranch {
                    name: name.to_owned(),
                    tip: tip.to_owned(),
                    on_remotes: on_remotes.collect(),
                    number: number.and_then(|number| number.parse().ok()),
                })
            })
            .collect())
    }

    pub fn branches_of(&self, merged: &Merged) -> anyhow::Result<Vec<LocalBranch>> {
        let head = &merged.head_ref_name;
        let is_its = |branch: &LocalBranch| {
            let may_go =
                !merged.is_long_lived(&branch.name) && !branch.name.starts_with(BRANCH_PREFIX);
            if branch.number.is_some() {
                return branch.number == Some(merged.number) && may_go;
            }
            let of = merged.head_repository.as_ref();
            let is_the_head = |on: &OnRemote| {
                on.name == *head
                    && (branch.tip == merged.head_ref_oid
                        || of.is_some_and(|of| {
                            self.is_of(&on.remote, &of.name_with_owner, Side::Push)
                        }))
            };
            (branch.name == *head || may_go) && branch.on_remotes.iter().any(is_the_head)
        };
        let mut branches = self.branches()?;
        branches.retain(is_its);
        Ok(branches)
    }

    fn urls(&self, remote: &str, side: Side) -> anyhow::Result<Vec<String>> {
        let root = self.root();
        let of = |what: &str| {
            let key = format!("remote.{remote}.{what}");
            lines(root, &["config", "--get-all", &key])
        };
        let (mut written, used) = match side {
            Side::Fetch => (of("url")?, lines(root, &["remote", "get-url", remote])?),
            Side::Push => {
                let pushed = of("pushurl")?;
                let written = match pushed.is_empty() {
                    true => of("url")?,
                    false => pushed,
                };
                (
                    written,
                    lines(root, &["remote", "get-url", "--push", remote])?,
                )
            }
        };
        if written.is_empty() {
            written.push(remote.to_owned());
            written.extend(lines(root, &["ls-remote", "--get-url", remote])?);
        }
        written.extend(used);
        Ok(written)
    }

    pub fn is_of(&self, remote: &str, repository: &str, side: Side) -> bool {
        self.urls(remote, side)
            .is_ok_and(|urls| urls.iter().any(|url| names(url, repository)))
    }

    pub fn remote_of(&self, repository: &str, side: Side) -> anyhow::Result<Option<Remote>> {
        let mut remotes = lines(self.root(), &["remote"])?;
        remotes.sort_by_key(|remote| remote != DEFAULT_REMOTE);
        Ok(remotes
            .into_iter()
            .find(|remote| self.is_of(remote, repository, side))
            .map(|name| Remote { name }))
    }

    pub fn tip_on(
        &mut self,
        remote: &Remote,
        side: Side,
        branch: &str,
    ) -> anyhow::Result<Option<String>> {
        let asked = (remote.name.clone(), side);
        if let Some(heads) = self.on_remotes.get(&asked) {
            return Ok(heads.get(branch).cloned());
        }
        let url = match side {
            Side::Fetch => self.git(&["remote", "get-url", &remote.name])?,
            Side::Push => self.git(&["remote", "get-url", "--push", &remote.name])?,
        };
        let listed = self.git(&["ls-remote", "--heads", &url])?;
        let heads: BTreeMap<String, String> = listed
            .lines()
            .filter_map(|line| {
                let (commit, name) = line.split_once('\t')?;
                Some((name.strip_prefix(HEADS)?.to_owned(), commit.to_owned()))
            })
            .collect();
        let tip = heads.get(branch).cloned();
        self.on_remotes.insert(asked, heads);
        Ok(tip)
    }

    fn has_the_head_of(&self, merged: &Merged) -> anyhow::Result<bool> {
        let head = &merged.head_ref_oid;
        if self.commit_of(head)?.is_some() {
            return Ok(true);
        }
        if let Some(remote) = self.remote_of(&merged.repository, Side::Fetch)? {
            let of = format!("refs/pull/{}/head", merged.number);
            GIT.ran(
                self.root(),
                &["fetch", "-q", "--no-write-fetch-head", &remote.name, &of],
            )?;
        }
        Ok(self.commit_of(head)?.is_some())
    }

    pub fn is_of_a_unit(&self, branch: &str, tip: &str) -> anyhow::Result<bool> {
        Ok(branch.starts_with(BRANCH_PREFIX) && !a_session_started(self.root(), branch, tip)?)
    }

    pub fn head_is_of_a_unit(&self, merged: &Merged) -> anyhow::Result<bool> {
        let head = &merged.head_ref_name;
        Ok(head.starts_with(BRANCH_PREFIX)
            && (!self.has_the_head_of(merged)? || self.is_of_a_unit(head, &merged.head_ref_oid)?))
    }

    pub fn commits_beyond(
        &self,
        tip: &str,
        merged: &Merged,
    ) -> anyhow::Result<Option<Vec<String>>> {
        let head = &merged.head_ref_oid;
        if tip == head {
            return Ok(Some(Vec::new()));
        }
        if !self.has_the_head_of(merged)? {
            return Ok(None);
        }
        let beyond = self.git(&["rev-list", tip, "--not", head])?;
        let named = beyond.lines().map(|commit| short(commit).to_owned());
        Ok(Some(named.collect()))
    }

    pub fn trees_on(&self, branch: &str) -> anyhow::Result<TreesOnBranch> {
        Ok(self.trees.on(branch)?)
    }

    pub fn remove_tree(&self, branch: &str, tree: &BranchTree) -> anyhow::Result<Option<TreeKept>> {
        Ok(self.trees.remove(branch, tree)?)
    }

    pub fn delete(&self, branch: &LocalBranch) -> anyhow::Result<()> {
        match self.tip_here(&branch.name)? {
            None => return Ok(()),
            Some(tip) if tip != branch.tip => {
                bail!("a commit was made on it just now, {}", short(&tip))
            }
            Some(_) => {}
        }
        self.git(&["branch", "-q", "-D", "--", &branch.name])?;
        Ok(())
    }

    pub fn delete_on(&self, remote: &Remote, branch: &str, tip: &str) -> anyhow::Result<()> {
        let only_at = format!("--force-with-lease={HEADS}{branch}:{tip}");
        let deleted = format!(":{HEADS}{branch}");
        self.git(&["push", "-q", &only_at, &remote.name, &deleted])?;
        Ok(())
    }

    pub fn bring_up(&mut self, remote: &Remote, base: &str) -> anyhow::Result<Brought> {
        let name = &remote.name;
        let Some(here) = self.tip_here(base)? else {
            return Ok(Brought::WasThere);
        };
        if self.tip_on(remote, Side::Fetch, base)?.is_none() {
            return Ok(Brought::Not(format!("{name} has no such branch any more")));
        }
        let tracking = format!("refs/remotes/{name}/{base}");
        let refspec = format!("+{HEADS}{base}:{tracking}");
        self.git(&["fetch", "-q", name, &refspec])?;
        let there = self.git(&["rev-parse", "--verify", &tracking])?;
        let ahead = self.git(&["rev-list", &here, "--not", &there])?;
        let behind = self.git(&["rev-list", "--count", &there, "--not", &here])?;
        if behind == "0" {
            return Ok(Brought::WasThere);
        }
        if !ahead.is_empty() {
            let ahead: Vec<String> = ahead.lines().map(|one| short(one).to_owned()).collect();
            let own = some_of(&ahead);
            return Ok(Brought::Not(format!("it has commits {name} lacks: {own}")));
        }
        let trees = self.trees_on(base)?;
        match trees.trees.first() {
            None => {
                let local = format!("{HEADS}{base}");
                self.git(&["update-ref", &local, &there, &here])?;
            }
            Some(tree) if tree.kept == Some(TreeKept::OfWf) => {
                return Ok(Brought::Not(format!(
                    "the factory's own work tree {} has it checked out",
                    tree.path.display()
                )));
            }
            Some(tree) if !tree.path.is_dir() => {
                return Ok(Brought::Not(format!(
                    "the folder of the work tree that has it checked out, {}, is gone",
                    tree.path.display()
                )));
            }
            Some(tree) => {
                let files = crate::host::in_the_way(&tree.path, &here, &there)?;
                if !files.is_empty() {
                    return Ok(Brought::Not(format!(
                        "git does not move it in {}: set aside the files in the way first: {}",
                        tree.path.display(),
                        some_of(&files)
                    )));
                }
                let args = [
                    "merge",
                    "-q",
                    "--ff-only",
                    "--no-autostash",
                    "--no-overwrite-ignore",
                    &there,
                ];
                let ran = GIT.ran(&tree.path, &args)?;
                if ran.code != Some(0) {
                    return Ok(Brought::Not(format!(
                        "git does not move it in {}: {}",
                        tree.path.display(),
                        ran.stderr.split_whitespace().collect::<Vec<_>>().join(" ")
                    )));
                }
            }
        }
        Ok(Brought::To(there))
    }
}
