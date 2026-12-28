use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::git::{Git, fields, path_of};

pub const HEAD: &str = "HEAD";
pub const BRANCHES: &str = "refs/heads/";
const HEAD_FOR_SHORT: &str = "@";
const THE_BRANCH_BEFORE: &str = "-";
const OPENS_A_REFLOG_OR_UPSTREAM: &str = "@{";
const ANY_REMOTE: &str = "refs/remotes/*/";
const READ_AS_A_PATTERN: [char; 3] = ['*', '?', '['];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Content {
    WorkTree,
    Index,
    Commit(String),
    Nowhere,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub from: Vec<String>,
    pub to: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stand {
    pub tip: Option<String>,
    pub on: Vec<String>,
    pub picked: Vec<String>,
    pub made_of: Vec<Change>,
    pub pulled_from: Vec<String>,
    pub unread: Vec<String>,
}

impl Stand {
    pub fn at(commit: String) -> Stand {
        Stand {
            tip: Some(commit.clone()),
            on: vec![commit],
            ..Stand::default()
        }
    }

    pub fn known_only_after(name: &str) -> Stand {
        let mut stand = Stand::default();
        stand.is_unread_after(name);
        stand
    }

    pub fn is_unread_after(&mut self, name: &str) {
        self.tip = None;
        self.unread.push(format!(
            "which commits git {name} leaves is known only when it runs, and a push in a call of its own is read"
        ));
    }

    pub fn takes_in(&mut self, other: Stand) {
        self.tip = None;
        self.on.extend(other.on);
        self.picked.extend(other.picked);
        self.made_of.extend(other.made_of);
        self.pulled_from.extend(other.pulled_from);
        self.unread.extend(other.unread);
    }
}

pub struct Covers(Vec<PathBuf>);

impl Covers {
    pub fn of(folder: &Path, operands: &[String]) -> Covers {
        Covers(
            operands
                .iter()
                .map(|named| wf::guard::where_it_is_or_would_be(&folder.join(named)))
                .collect(),
        )
    }

    pub fn surely(&self, file: &Path) -> bool {
        self.0.iter().any(|named| file.starts_with(named))
    }

    pub fn maybe(&self, file: &Path) -> bool {
        let file_in_words = file.to_string_lossy();
        self.surely(file)
            || self.0.iter().any(|named| {
                let named = named.to_string_lossy();
                let (Some(first), Some(last)) = (
                    named.find(READ_AS_A_PATTERN),
                    named.rfind(['*', '?', ']', '[']),
                ) else {
                    return false;
                };
                file_in_words.starts_with(&named[..first])
                    && file_in_words.ends_with(&named[last + 1..])
            })
    }
}

pub struct Added {
    pub covers: Option<Covers>,
    pub only_tracked: bool,
    pub forced: bool,
}

pub struct Tree {
    pub top: PathBuf,
    pub now: Stand,
    pub branch: Option<String>,
    pub began_on: Option<String>,
    began_at: Option<String>,
    pub before: Option<(Option<String>, Stand)>,
    pub moved: BTreeMap<String, Stand>,
    pub merging: Option<String>,
    pub bases: Vec<String>,
    pub brings: Vec<Change>,
    pub restores_a_stash: bool,
    pub restored_ignores: BTreeMap<usize, Vec<PathBuf>>,
    pub may_change_any_ignore: bool,
    index: BTreeMap<PathBuf, Content>,
    disk: BTreeMap<PathBuf, Content>,
    rest_of_the_index: Content,
    rest_of_the_disk: Content,
    pub let_go: BTreeSet<PathBuf>,
    pub untracked: BTreeSet<PathBuf>,
    pub adds: Vec<Added>,
}

impl Tree {
    pub fn at(top: PathBuf) -> anyhow::Result<Tree> {
        let (head, merging) = head_and_what_it_merges(&top)?;
        let branch = Git::new(&top, &["symbolic-ref", "--quiet", "--short", HEAD])
            .bytes_or_none_at_exit_1()?
            .map(|name| String::from_utf8_lossy(&name).trim().to_owned());
        let bases = match &head {
            Some(head) => vec![head.clone()],
            None => vec![empty_tree(&top)?],
        };
        Ok(Tree {
            merging,
            top,
            now: head.clone().map(Stand::at).unwrap_or_default(),
            began_on: branch.clone(),
            branch,
            began_at: head,
            before: None,
            moved: BTreeMap::new(),
            bases,
            brings: Vec::new(),
            restores_a_stash: false,
            restored_ignores: BTreeMap::new(),
            may_change_any_ignore: false,
            index: BTreeMap::new(),
            disk: BTreeMap::new(),
            rest_of_the_index: Content::Index,
            rest_of_the_disk: Content::WorkTree,
            let_go: BTreeSet::new(),
            untracked: BTreeSet::new(),
            adds: Vec::new(),
        })
    }

    pub fn in_the_index(&self, file: &Path) -> &Content {
        self.index.get(file).unwrap_or(&self.rest_of_the_index)
    }

    pub fn on_disk(&self, file: &Path) -> &Content {
        self.disk.get(file).unwrap_or(&self.rest_of_the_disk)
    }

    pub fn taken_with_every_change(&self, file: &Path) -> &Content {
        let staged = self.in_the_index(file);
        if *staged == Content::Nowhere || self.let_go.contains(file) {
            return &Content::Nowhere;
        }
        match self.on_disk(file) {
            Content::Index => staged,
            on_disk => on_disk,
        }
    }

    pub fn has_taken_every_change(&mut self) {
        let files: BTreeSet<PathBuf> = self
            .index
            .keys()
            .chain(self.disk.keys())
            .chain(&self.let_go)
            .cloned()
            .collect();
        self.has_taken(&files);
        if self.rest_of_the_disk != Content::Index {
            self.rest_of_the_index = self.rest_of_the_disk.clone();
        }
    }

    pub fn has_taken(&mut self, files: &BTreeSet<PathBuf>) {
        for file in files {
            let taken = self.taken_with_every_change(file).clone();
            self.index.insert(file.clone(), taken);
        }
    }

    pub fn contents(&self, with_the_disk: bool) -> BTreeSet<Content> {
        let staged = self.index.values().chain([&self.rest_of_the_index]);
        let on_disk = self.disk.values().chain([&self.rest_of_the_disk]);
        staged
            .chain(on_disk.filter(|_| with_the_disk))
            .filter(|content| **content != Content::Nowhere)
            .cloned()
            .collect()
    }

    pub fn index_is_as_it_was(&self) -> bool {
        self.rest_of_the_index == Content::Index
    }

    pub fn stage(&mut self, file: PathBuf) {
        let on_disk = self.on_disk(&file).clone();
        self.let_go.remove(&file);
        if on_disk != Content::Index {
            self.index.insert(file, on_disk);
        }
    }

    pub fn becomes(&mut self, file: PathBuf, content: &Content, index: bool, disk: bool) {
        if index {
            self.untracked.remove(&file);
            self.index.insert(file.clone(), content.clone());
        }
        if disk {
            self.disk.insert(file, content.clone());
        }
    }

    pub fn touched_in(&self, covers: &Covers) -> Vec<PathBuf> {
        self.index
            .keys()
            .chain(self.disk.keys())
            .chain(&self.untracked)
            .filter(|file| covers.surely(&self.top.join(file)))
            .cloned()
            .collect()
    }

    pub fn index_is_the_commit(&mut self) -> anyhow::Result<()> {
        let base = self.base().to_owned();
        self.let_go = changed_names(
            &self.top,
            &["--cached", "--diff-filter=A", &base],
            &[] as &[String],
        )?;
        self.index.clear();
        self.untracked.clear();
        self.adds.clear();
        self.rest_of_the_index = Content::Commit(base);
        Ok(())
    }

    pub fn restores_ignores<'a>(
        &mut self,
        nth: usize,
        files: impl IntoIterator<Item = &'a PathBuf>,
    ) {
        for file in files {
            if file.ends_with(super::ignored::IGNORES) {
                self.restored_ignores
                    .entry(nth)
                    .or_default()
                    .push(self.top.join(file));
            }
        }
    }

    pub fn changes_ignores(&mut self, nth: usize, against: &[&str]) -> anyhow::Result<()> {
        let paths = [format!(":(glob)**/{}", super::ignored::IGNORES)];
        self.restores_ignores(nth, &changed_names(&self.top, against, &paths)?);
        Ok(())
    }

    pub fn everything_is(&mut self, nth: usize, base: String) -> anyhow::Result<()> {
        self.changes_ignores(nth, &[&base])?;
        self.index.clear();
        self.disk.clear();
        self.let_go.clear();
        self.untracked.clear();
        self.adds.clear();
        self.brings.clear();
        self.rest_of_the_index = Content::Commit(base.clone());
        self.rest_of_the_disk = Content::Commit(base.clone());
        self.bases = vec![base];
        Ok(())
    }

    pub fn base(&self) -> &str {
        self.bases.first().map_or(HEAD, String::as_str)
    }

    pub fn is_based_on_now(&self) -> bool {
        self.now.on == self.bases && self.now.picked.is_empty() && self.now.made_of.is_empty()
    }

    pub fn moves_to(&mut self, mut target: Stand) -> anyhow::Result<()> {
        if target == self.now {
            return Ok(());
        }
        self.merging = None;
        if let Some(commit) = &target.tip {
            if self.is_based_on_now() {
                self.bases = vec![commit.clone()];
            } else {
                let mut on = self.now.on.iter();
                self.brings.extend(on.next().map(|to| Change {
                    from: vec![commit.clone()],
                    to: to.clone(),
                }));
                for other in on {
                    self.brings.push(Change {
                        from: vec![forked_from(&self.top, commit, other)?],
                        to: other.clone(),
                    });
                }
                for picked in &self.now.picked {
                    self.brings.push(change_of(&self.top, picked, None)?);
                }
                self.brings.append(&mut self.now.made_of);
            }
        } else {
            target.unread.push(String::from(
                "the commit it resets to is made in the same call",
            ));
        }
        target.unread.append(&mut self.now.unread);
        self.now = target;
        Ok(())
    }

    pub fn switches_to(&mut self, branch: Option<String>, stand: Stand) {
        self.merging = None;
        let left = std::mem::replace(&mut self.now, stand);
        let from = std::mem::replace(&mut self.branch, branch);
        if let Some(from) = &from {
            self.moved.insert(from.clone(), left.clone());
        }
        self.before = Some((from, left));
    }

    pub fn branch_stand(&self, name: &str) -> Option<&Stand> {
        let name = name.strip_prefix(BRANCHES).unwrap_or(name);
        if self.branch.as_deref() == Some(name) {
            Some(&self.now)
        } else {
            self.moved.get(name)
        }
    }

    pub fn stand_of(&self, named: &str) -> anyhow::Result<Option<Stand>> {
        if is_head(named) {
            return Ok((self.now != Stand::default()).then(|| self.now.clone()));
        }
        if named == THE_BRANCH_BEFORE {
            if let Some((_, stand)) = &self.before {
                return Ok(Some(stand.clone()));
            }
            return Ok(revision(&self.top, "@{-1}")?.map(Stand::at));
        }
        if let Some(stand) = self.branch_stand(named) {
            return Ok(Some(stand.clone()));
        }
        let Some(named) = self.as_named_now(named) else {
            return Ok(None);
        };
        Ok(revision(&self.top, &named)?.map(Stand::at))
    }

    pub fn as_named_now(&self, range: &str) -> Option<String> {
        let sides: Vec<&str> = range.split("..").collect();
        let is_a_range = sides.len() > 1;
        let sides: Option<Vec<String>> = sides
            .into_iter()
            .map(|side| {
                let name = side.trim_start_matches(['^', '.']);
                let before = &side[..side.len() - name.len()];
                let name = if name.is_empty() && is_a_range {
                    HEAD
                } else {
                    name
                };
                self.one_named_now(name)
                    .map(|name| format!("{before}{name}"))
            })
            .collect();
        Some(sides?.join(".."))
    }

    fn one_named_now(&self, named: &str) -> Option<String> {
        if named.starts_with(OPENS_A_REFLOG_OR_UPSTREAM) {
            let has_switched = self.branch != self.began_on;
            return match &self.branch {
                Some(branch) if has_switched => Some(format!("{branch}{named}")),
                _ => Some(named.to_owned()),
            };
        }
        let ends = [
            named.find(['~', '^', ':']),
            named.find(OPENS_A_REFLOG_OR_UPSTREAM),
        ];
        let end = ends.into_iter().flatten().min().unwrap_or(named.len());
        let (name, rest) = named.split_at(end);
        let stand = if is_head(name) {
            Some(&self.now)
        } else {
            self.branch_stand(name)
        };
        match stand {
            None => Some(named.to_owned()),
            Some(_) if rest.starts_with(OPENS_A_REFLOG_OR_UPSTREAM) => {
                (self.now.tip == self.began_at).then(|| named.to_owned())
            }
            Some(stand) => stand.tip.as_ref().map(|tip| format!("{tip}{rest}")),
        }
    }

    pub fn on_a_remote(&self, branch: &str) -> anyhow::Result<Option<Stand>> {
        let asked = [
            "for-each-ref",
            "--count=1",
            "--format=%(objectname)",
            &format!("{ANY_REMOTE}{branch}"),
        ];
        let commit = Git::new(&self.top, &asked).text()?;
        Ok((!commit.is_empty()).then(|| Stand::at(commit)))
    }
}

pub fn is_head(named: &str) -> bool {
    named == HEAD || named == HEAD_FOR_SHORT
}

fn head_and_what_it_merges(top: &Path) -> anyhow::Result<(Option<String>, Option<String>)> {
    let args = [
        "rev-parse",
        "--revs-only",
        "HEAD^{commit}",
        "MERGE_HEAD^{commit}",
    ];
    let known = Git::new(top, &args).text()?;
    let mut known = known.lines().map(str::to_owned);
    Ok((known.next(), known.next()))
}

pub fn revision(top: &Path, named: &str) -> anyhow::Result<Option<String>> {
    let commit = format!("{named}^{{commit}}");
    let args = [
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &commit,
    ];
    let answer = Git::new(top, &args).bytes_or_none_at_exit_1()?;
    Ok(answer.map(|id| String::from_utf8_lossy(&id).trim().to_owned()))
}

pub fn empty_tree(top: &Path) -> anyhow::Result<String> {
    Git::new(top, &["hash-object", "-t", "tree", "/dev/null"]).text()
}

pub fn parents_of(top: &Path, commit: &str) -> anyhow::Result<Vec<String>> {
    let answer = Git::new(top, &["rev-parse", &format!("{commit}^@")]).text()?;
    Ok(answer.lines().map(str::to_owned).collect())
}

pub fn or_nothing(top: &Path, commits: Vec<String>) -> anyhow::Result<Vec<String>> {
    if commits.is_empty() {
        Ok(vec![empty_tree(top)?])
    } else {
        Ok(commits)
    }
}

pub fn change_of(top: &Path, commit: &str, against: Option<usize>) -> anyhow::Result<Change> {
    let parents = parents_of(top, commit)?;
    let from = match against {
        Some(nth) => parents
            .into_iter()
            .nth(nth.saturating_sub(1))
            .into_iter()
            .collect(),
        None => parents,
    };
    Ok(Change {
        from: or_nothing(top, from)?,
        to: commit.to_owned(),
    })
}

pub fn forked_from(top: &Path, one: &str, other: &str) -> anyhow::Result<String> {
    let base = Git::new(top, &["merge-base", one, other]).bytes_or_none_at_exit_1()?;
    match base {
        Some(base) => Ok(String::from_utf8_lossy(&base).trim().to_owned()),
        None => empty_tree(top),
    }
}

pub fn changed_names(
    folder: &Path,
    against: &[&str],
    paths: &[String],
) -> anyhow::Result<BTreeSet<PathBuf>> {
    let mut args = vec![
        "diff",
        "--name-only",
        "-z",
        "--no-relative",
        "--no-renames",
        "--no-ext-diff",
        "--ignore-submodules=dirty",
    ];
    args.extend(against);
    args.push("--");
    args.extend(paths.iter().map(String::as_str));
    let answer = Git::new(folder, &args).bytes()?;
    Ok(fields(&answer).map(path_of).collect())
}

pub fn tracked_names(folder: &Path, paths: &[String]) -> anyhow::Result<BTreeSet<PathBuf>> {
    let mut args = vec!["ls-files", "--full-name", "-z", "--"];
    args.extend(paths.iter().map(String::as_str));
    let answer = Git::new(folder, &args).bytes()?;
    Ok(fields(&answer).map(path_of).collect())
}
