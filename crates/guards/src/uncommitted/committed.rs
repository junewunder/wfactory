use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::git::what_git_would_do;
use wf::report::shell::Ran;
use wf::report::shell::git::{Act, Does};

use super::deleted::{Taken, folder_git_starts_in};
use super::{FILLED_IN_BY_THE_SHELL, LostHere, may_have, uncommitted};
use crate::forced_push::clone::{BRANCHES, CloneHere};
use crate::git_words::subcommand;

const THE_BRANCH_BEFORE: [&str; 2] = ["-", "@{-1}"];
const THE_COMMIT_CHECKED_OUT: [&str; 2] = ["HEAD", "@"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum On {
    Branch(String),
    NoBranchIn(PathBuf),
    NotKnownIn(PathBuf),
}

struct Head {
    now: On,
    before: Option<On>,
}

pub struct Commit {
    pub checkout: PathBuf,
    pub files: BTreeSet<PathBuf>,
    pub may_hold_ignored: bool,
    pub is_an_amend: bool,
    held_by: BTreeSet<On>,
}

#[derive(Default)]
pub struct CommittedFirst {
    heads: BTreeMap<PathBuf, Head>,
    commits: Vec<Commit>,
    made: BTreeSet<String>,
    removed: BTreeSet<PathBuf>,
    is_somewhere_unknown: bool,
    taken: Vec<Taken>,
}

fn full(branch: &str) -> String {
    format!("{BRANCHES}{branch}")
}

fn is_filled_in(name: &str) -> bool {
    name.contains(FILLED_IN_BY_THE_SHELL)
}

#[derive(Default)]
struct Goes<'a> {
    creates: Option<&'a str>,
    begins_with_no_commit: bool,
    detaches: bool,
    tracks: bool,
    names_files: bool,
    operands: Vec<&'a str>,
}

impl<'a> Goes<'a> {
    fn read(creating: [char; 2], args: &'a [String]) -> Goes<'a> {
        let mut goes = Goes::default();
        let mut words = args.iter().map(String::as_str);
        while let Some(word) = words.next() {
            if word == "--" {
                goes.names_files = words.next().is_some();
                break;
            }
            if let Some(long) = word.strip_prefix("--") {
                let (name, value) = match long.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (long, None),
                };
                if ["cr", "force-", "or"]
                    .iter()
                    .any(|start| name.starts_with(start))
                {
                    goes.creates = value.or_else(|| words.next());
                }
                goes.begins_with_no_commit |= name.starts_with("or");
                goes.detaches |= name.starts_with("d") && !name.starts_with("di");
                goes.tracks |= name.starts_with("tr");
            } else if let Some(letters) = word.strip_prefix('-').filter(|rest| !rest.is_empty()) {
                let flags = match letters.split_once(creating) {
                    Some((flags, "")) => {
                        goes.creates = words.next();
                        flags
                    }
                    Some((flags, name)) => {
                        goes.creates = Some(name);
                        flags
                    }
                    None => letters,
                };
                goes.detaches |= flags.contains('d');
                goes.tracks |= flags.contains('t');
            } else {
                goes.operands.push(word);
            }
        }
        goes
    }
}

impl CommittedFirst {
    pub fn follow(
        &mut self,
        ran: &Ran,
        folder: &Path,
        staged: &BTreeMap<PathBuf, LostHere>,
    ) -> anyhow::Result<()> {
        let Some((name, args)) = subcommand(&ran.args) else {
            return Ok(());
        };
        let creating = match name {
            "switch" => ['c', 'C'],
            "checkout" => ['b', 'B'],
            "branch" => return self.follow_branch(ran, args, folder),
            "commit" => return self.follow_commit(ran, folder, staged),
            _ => return Ok(()),
        };
        let Some(top) = checkout_of(ran, folder)? else {
            return Ok(());
        };
        let clone = CloneHere { folder: &top };
        let goes = Goes::read(creating, args);
        let to = if let Some(new) = goes.creates {
            if goes.begins_with_no_commit {
                self.made.insert(full(new));
            } else {
                self.also_on(new, goes.operands.first().copied(), &top)?;
            }
            On::Branch(full(new))
        } else if goes.detaches {
            On::NoBranchIn(top.clone())
        } else if goes.names_files {
            return Ok(());
        } else {
            let [to] = goes.operands[..] else {
                return Ok(());
            };
            if THE_BRANCH_BEFORE.contains(&to) {
                self.before(&top)?
            } else if is_filled_in(to) {
                On::NotKnownIn(top.clone())
            } else if goes.tracks {
                On::Branch(full(to.split_once('/').map_or(to, |(_, branch)| branch)))
            } else if self.made.contains(&full(to)) || clone.commit(&full(to))?.is_some() {
                On::Branch(full(to))
            } else if clone.commit(to)?.is_some() {
                On::NoBranchIn(top.clone())
            } else if name == "checkout" && names_a_file(&folder_git_starts_in(ran, folder), to) {
                return Ok(());
            } else {
                On::Branch(full(to))
            }
        };
        let head = self.head(&top)?;
        head.before = Some(std::mem::replace(&mut head.now, to));
        Ok(())
    }

    fn follow_branch(&mut self, ran: &Ran, args: &[String], folder: &Path) -> anyhow::Result<()> {
        let (flags, operands): (Vec<&str>, Vec<&str>) = args
            .iter()
            .map(String::as_str)
            .partition(|arg| arg.starts_with('-'));
        let all_are = |known: &[&str]| flags.iter().all(|flag| known.contains(flag));
        let moves = !flags.is_empty() && all_are(&["-m", "-M", "--move", "-f", "--force"]);
        let makes = all_are(&["-f", "--force", "-q", "--quiet"]);
        if operands.is_empty() || !(moves || makes) {
            return Ok(());
        }
        let Some(top) = checkout_of(ran, folder)? else {
            return Ok(());
        };
        if makes {
            return self.also_on(operands[0], operands.get(1).copied(), &top);
        }
        let (from, to) = match operands[..] {
            [to] => (self.now(&top)?, to),
            [from, to, ..] => (On::Branch(full(from)), to),
            [] => return Ok(()),
        };
        let to = On::Branch(full(to));
        for commit in &mut self.commits {
            if commit.held_by.remove(&from) {
                commit.held_by.insert(to.clone());
            }
        }
        for head in self.heads.values_mut().filter(|head| head.now == from) {
            head.now = to.clone();
        }
        Ok(())
    }

    fn follow_commit(
        &mut self,
        ran: &Ran,
        folder: &Path,
        staged: &BTreeMap<PathBuf, LostHere>,
    ) -> anyhow::Result<()> {
        let call = what_git_would_do(ran, folder)?;
        let top = call
            .as_ref()
            .and_then(|call| call.checkout.as_ref()?.work_tree.clone());
        let (Some(call), Some(top)) = (call, top) else {
            self.is_somewhere_unknown = true;
            return Ok(());
        };
        let here = staged.get(&top);
        let mut files = here
            .map(|here| here.staged_or_unstaged_first.clone())
            .unwrap_or_default();
        match call.does {
            Does::OnlyReads => return Ok(()),
            Does::Acts(acts) if !ran.args.iter().any(|arg| is_filled_in(arg)) => {
                for act in acts {
                    if let Act::Commits { files: found, .. } = act {
                        files.extend(found);
                    }
                }
            }
            _ => files.extend(uncommitted(&top, "--untracked-files=no")?),
        }
        let held_by = BTreeSet::from([self.now(&top)?]);
        self.commits.push(Commit {
            checkout: top,
            files,
            may_hold_ignored: here.is_some_and(|here| here.may_stage_ignored_first),
            is_an_amend: may_have(ran, |flags| flags.long("--am")),
            held_by,
        });
        Ok(())
    }

    fn head(&mut self, top: &Path) -> anyhow::Result<&mut Head> {
        if !self.heads.contains_key(top) {
            let branch = CloneHere { folder: top }.branch()?;
            let now = branch.map_or_else(
                || On::NoBranchIn(top.to_owned()),
                |name| On::Branch(full(&name)),
            );
            self.heads
                .insert(top.to_owned(), Head { now, before: None });
        }
        self.heads
            .get_mut(top)
            .ok_or_else(|| anyhow::anyhow!("no branch was read in {}", top.display()))
    }

    fn now(&mut self, top: &Path) -> anyhow::Result<On> {
        Ok(self.head(top)?.now.clone())
    }

    fn before(&mut self, top: &Path) -> anyhow::Result<On> {
        if let Some(before) = &self.head(top)?.before {
            return Ok(before.clone());
        }
        let named = CloneHere { folder: top }.ref_called("@{-1}").ok().flatten();
        Ok(named
            .filter(|named| named.starts_with(BRANCHES))
            .map_or_else(|| On::NoBranchIn(top.to_owned()), On::Branch))
    }

    fn also_on(&mut self, new: &str, start: Option<&str>, top: &Path) -> anyhow::Result<()> {
        let start = match start {
            Some(name) if !THE_COMMIT_CHECKED_OUT.contains(&name) => On::Branch(full(name)),
            _ => self.now(top)?,
        };
        let new = full(new);
        let clone = CloneHere { folder: top };
        if clone.commit(&new)?.is_none() {
            for commit in &mut self.commits {
                if commit.held_by.contains(&start) {
                    commit.held_by.insert(On::Branch(new.clone()));
                }
            }
        }
        self.made.insert(new);
        Ok(())
    }

    pub fn what_head_names(&self, top: &Path) -> Option<&On> {
        self.heads.get(top).map(|head| &head.now)
    }

    pub fn what_was_checked_out_before(&self, top: &Path) -> Option<&On> {
        self.heads.get(top)?.before.as_ref()
    }

    pub fn lose_to(&mut self, taken: Taken) -> Lost {
        self.removed.extend(taken.trees.iter().cloned());
        let mut commits = std::mem::take(&mut self.commits);
        for commit in &mut commits {
            let checkout = &commit.checkout;
            commit
                .held_by
                .retain(|on| !self.takes(&taken, on, checkout));
        }
        let (kept, lost) = commits
            .into_iter()
            .partition(|commit| !commit.held_by.is_empty());
        self.commits = kept;
        let one_is_somewhere_unknown = self.is_somewhere_unknown && taken.may_take_a_commit();
        self.taken.push(taken);
        Lost {
            commits: lost,
            one_is_somewhere_unknown,
        }
    }

    pub fn lose_to_all_again(&mut self) -> Vec<Lost> {
        std::mem::take(&mut self.taken)
            .into_iter()
            .map(|taken| self.lose_to(taken))
            .collect()
    }

    fn takes(&self, taken: &Taken, on: &On, checkout: &Path) -> bool {
        let is_checked_out = || {
            self.heads
                .iter()
                .any(|(top, head)| head.now == *on && !self.removed.contains(top))
        };
        match on {
            On::NoBranchIn(top) => taken.trees.contains(top),
            On::NotKnownIn(_) if taken.trees.contains(checkout) => true,
            _ if taken.leaves_what_is_checked_out && is_checked_out() => false,
            On::NotKnownIn(_) => taken.takes_a_branch(),
            On::Branch(full) => {
                taken.refs.contains(full)
                    || taken.refs.iter().any(|named| is_filled_in(named))
                    || (is_filled_in(full) && taken.takes_a_branch())
                    || taken.any_branch_but.as_ref().is_some_and(|spared| {
                        full.strip_prefix(BRANCHES)
                            .is_some_and(|name| !spared.iter().any(|spared| spared == name))
                    })
            }
        }
    }
}

pub struct Lost {
    pub commits: Vec<Commit>,
    pub one_is_somewhere_unknown: bool,
}

fn checkout_of(ran: &Ran, folder: &Path) -> anyhow::Result<Option<PathBuf>> {
    let call = what_git_would_do(ran, folder)?;
    Ok(call.and_then(|call| call.checkout?.work_tree))
}

fn names_a_file(folder: &Path, named: &str) -> bool {
    let tracked = CloneHere { folder }
        .git(&["ls-files", "-z", "--", named])
        .bytes();
    tracked.is_ok_and(|tracked| !tracked.is_empty())
}
