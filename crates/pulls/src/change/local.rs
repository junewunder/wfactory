use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use lane::{DEFAULT_GIT_LIMIT, Git};

use crate::branch::git as answer_of_git;
use crate::change::{AddedCommit, Branch, ChangedFile, HowChanged};

const HEADS: &str = "refs/heads/";
const USUAL_REMOTES: [&str; 2] = ["upstream", "origin"];
const CHOSEN_BY_GH: &str = "base";
pub const FETCH: [&str; 5] = [
    "fetch",
    "--quiet",
    "--no-tags",
    "--no-prune",
    "--no-recurse-submodules",
];
pub const LINK: &str = "120000";
const SUBMODULE: &str = "160000";

pub struct Local {
    pub root: PathBuf,
    pub git: Git<'static>,
    pub remote: Option<String>,
    pub base_branch: String,
    pub default_branch: Option<String>,
    pub base: String,
    pub base_commit: String,
    pub head: String,
    pub fork_point: String,
    pub on_branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub old_mode: String,
    pub new_mode: String,
    pub old: String,
    pub new: String,
    pub how: HowChanged,
}

impl Entry {
    pub fn holds_text_or_data(&self) -> bool {
        self.how != HowChanged::Removed && self.new_mode != SUBMODULE && !self.is_a_link()
    }

    pub fn was_a_file(&self) -> bool {
        self.how == HowChanged::Changed && self.old_mode != SUBMODULE && self.old_mode != LINK
    }

    pub fn mode_change(&self) -> Option<String> {
        (self.how == HowChanged::Changed && self.old_mode != self.new_mode)
            .then(|| format!("{} to {}", self.old_mode, self.new_mode))
    }

    pub fn is_a_link(&self) -> bool {
        self.new_mode == LINK
    }
}

fn entry(described: &str, path: &str) -> Option<Entry> {
    let fields = described.trim_start_matches(':');
    let parents = described.len() - fields.len();
    let fields: Vec<&str> = fields.split(' ').collect();
    let at = |place: usize| fields.get(place).map(|field| (*field).to_owned());
    let status = fields.last()?;
    Some(Entry {
        path: path.to_owned(),
        old_mode: at(0)?,
        new_mode: at(parents)?,
        old: at(parents + 1)?,
        new: at(2 * parents + 1)?,
        how: match () {
            () if status.contains('D') => HowChanged::Removed,
            () if status.chars().all(|one| one == 'A') => HowChanged::Added,
            () => HowChanged::Changed,
        },
    })
}

fn entries(raw: &[u8]) -> Vec<(Option<String>, Entry)> {
    let raw = String::from_utf8_lossy(raw);
    let mut commit = None;
    let mut read = Vec::new();
    let mut fields = raw.split('\0').filter(|field| !field.is_empty());
    while let Some(field) = fields.next() {
        if !field.starts_with(':') {
            commit = Some(field.to_owned());
        } else if let Some(entry) = fields.next().and_then(|path| entry(field, path)) {
            read.push((commit.clone(), entry));
        }
    }
    read
}

pub fn remote_of(root: &Path) -> anyhow::Result<String> {
    let remotes = answer_of_git(root, &["remote"])?.context(
        "this repository has no remote, so there is no base to compare with: add one with git remote add",
    )?;
    let remotes: Vec<&str> = remotes.lines().collect();
    for remote in &remotes {
        let chosen = format!("remote.{remote}.gh-resolved");
        if answer_of_git(root, &["config", "--get", &chosen])?.as_deref() == Some(CHOSEN_BY_GH) {
            return Ok((*remote).to_owned());
        }
    }
    match remotes.as_slice() {
        [only] => Ok((*only).to_owned()),
        several => USUAL_REMOTES
            .into_iter()
            .find(|usual| several.contains(usual))
            .map(str::to_owned)
            .with_context(|| {
                format!(
                    "cannot tell which remote a pull request goes to, of {}: choose it with gh repo set-default",
                    several.join(", ")
                )
            }),
    }
}

fn default_branch_of(root: &Path, remote: &str) -> anyhow::Result<Option<String>> {
    let head = format!("refs/remotes/{remote}/HEAD");
    let named = answer_of_git(root, &["symbolic-ref", "--quiet", &head])?;
    Ok(named.and_then(|named| {
        named
            .strip_prefix(&format!("refs/remotes/{remote}/"))
            .map(str::to_owned)
    }))
}

pub fn between(git: &Git<'_>, root: &Path, from: &str, to: &str) -> anyhow::Result<Vec<Entry>> {
    let args = [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        from,
        to,
    ];
    let raw = git.bytes(root, &args, None)?;
    Ok(entries(&raw).into_iter().map(|(_, entry)| entry).collect())
}

impl Local {
    pub fn against(root: &Path, base: Option<&str>) -> anyhow::Result<(Local, Option<String>)> {
        Local::against_remote(root, &remote_of(root)?, base)
    }

    pub fn against_remote(
        root: &Path,
        remote: &str,
        base: Option<&str>,
    ) -> anyhow::Result<(Local, Option<String>)> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let root = PathBuf::from(git.run(root, &["rev-parse", "--show-toplevel"])?);
        let remote = remote.to_owned();
        let known = default_branch_of(&root, &remote)?;
        let fetched = match base.or(known.as_deref()) {
            Some(branch) => {
                let into = format!("+{HEADS}{branch}:refs/remotes/{remote}/{branch}");
                git.run(&root, &[&FETCH[..], &[&remote, &into]].concat())
            }
            None => git.run(&root, &[&FETCH[..], &[&remote]].concat()),
        };
        let default_branch = match known {
            Some(known) => Some(known),
            None => default_branch_of(&root, &remote)?,
        };
        let base_branch = base
            .map(str::to_owned)
            .or_else(|| default_branch.clone())
            .with_context(|| {
                let why = fetched.as_ref().err().map(|error| format!(" ({error})"));
                format!(
                    "this clone does not know the default branch of {remote}{}: name the base with --base, or run git remote set-head {remote} --auto",
                    why.unwrap_or_default()
                )
            })?;
        let base = format!("{remote}/{base_branch}");
        let tip = format!("refs/remotes/{base}^{{commit}}");
        let tip = answer_of_git(&root, &["rev-parse", "--verify", "--quiet", &tip])?;
        let (base_commit, not_fetched) = match (tip, fetched) {
            (Some(tip), Ok(_)) => (tip, None),
            (Some(tip), Err(error)) => (
                tip,
                Some(format!(
                    "what {base} got since it was last fetched, because the fetch failed: {error}"
                )),
            ),
            (None, Err(error)) => {
                return Err(error).with_context(|| format!("there is no {base} here"));
            }
            (None, Ok(_)) => bail!("{remote} has no branch {base_branch}"),
        };
        let local = Local::from_the_tip(
            root,
            Some(remote),
            (base_branch, base),
            base_commit,
            default_branch,
        )?;
        Ok((local, not_fetched))
    }

    pub fn against_a_branch_here(root: &Path, base: &str, tip: String) -> anyhow::Result<Local> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let root = PathBuf::from(git.run(root, &["rev-parse", "--show-toplevel"])?);
        let base = base.to_owned();
        Local::from_the_tip(root, None, (base.clone(), base.clone()), tip, Some(base))
    }

    fn from_the_tip(
        root: PathBuf,
        remote: Option<String>,
        (base_branch, base): (String, String),
        base_commit: String,
        default_branch: Option<String>,
    ) -> anyhow::Result<Local> {
        let head = answer_of_git(
            &root,
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        )?
        .context("nothing is committed here yet")?;
        let fork_point =
            answer_of_git(&root, &["merge-base", &base_commit, &head])?.with_context(|| {
                let rest = remote.as_ref().map_or_else(String::new, |remote| {
                    format!(": if it is shallow, get the rest with git fetch --unshallow {remote}")
                });
                format!("this clone holds no commit that HEAD and {base} share{rest}")
            })?;
        let on_branch = answer_of_git(&root, &["symbolic-ref", "--quiet", "HEAD"])?
            .and_then(|name| name.strip_prefix(HEADS).map(str::to_owned));
        Ok(Local {
            root,
            git: Git::limited_to(DEFAULT_GIT_LIMIT),
            remote,
            base_branch,
            default_branch,
            base,
            base_commit,
            head,
            fork_point,
            on_branch,
        })
    }

    pub fn run(&self, args: &[&str]) -> anyhow::Result<String> {
        Ok(self.git.run(&self.root, args)?)
    }

    pub fn given(&self, args: &[&str], input: &str) -> anyhow::Result<Vec<u8>> {
        Ok(self.git.bytes(&self.root, args, Some(input.as_bytes()))?)
    }

    pub fn changes(&self) -> anyhow::Result<Vec<Entry>> {
        self.between(&self.fork_point, &self.head)
    }

    pub fn between(&self, from: &str, to: &str) -> anyhow::Result<Vec<Entry>> {
        between(&self.git, &self.root, from, to)
    }

    pub fn by_commit(&self, commits: &[AddedCommit]) -> anyhow::Result<Vec<(String, Entry)>> {
        let args = [
            "diff-tree",
            "--stdin",
            "-r",
            "-z",
            "--root",
            "-c",
            "--raw",
            "--no-abbrev",
            "--no-renames",
        ];
        let ids: String = commits
            .iter()
            .map(|commit| format!("{}\n", commit.id))
            .collect();
        Ok(entries(&self.given(&args, &ids)?)
            .into_iter()
            .filter_map(|(commit, entry)| Some((commit?.trim().to_owned(), entry)))
            .collect())
    }

    pub fn branch(&self, changes: &[Entry]) -> anyhow::Result<Branch> {
        let without_the_base = format!("^{}", self.base_commit);
        let listed = self.run(&[
            "rev-list",
            "--topo-order",
            "--reverse",
            "--no-commit-header",
            "--format=%H %s",
            &self.head,
            &without_the_base,
        ])?;
        let commits = listed.lines().map(AddedCommit::listed).collect();
        Ok(Branch {
            root: self.root.clone(),
            base: self.base.clone(),
            base_commit: self.base_commit.clone(),
            fork_point: self.fork_point.clone(),
            head: self.head.clone(),
            commits,
            files: changes
                .iter()
                .map(|entry| ChangedFile {
                    path: entry.path.clone(),
                    how: entry.how,
                })
                .collect(),
        })
    }
}
