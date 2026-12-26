use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::kept_still::{Event, State};
use machines::{Machine, step};
use serde::{Deserialize, Serialize};

use super::{Base, Finished, Gated, LISTED_AT_MOST, StackGate, StackLander, pass_by};
use crate::git::Git;
use crate::usage::{read_kept, write_kept};
use crate::{Error, ToGate};

pub const KEPT_STILL_AT_MOST: SignedDuration = SignedDuration::from_mins(60);
pub const KEPT_STILL_DIR: &str = "kept-still";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Conflicting {
    pull_request: u64,
    heads: BTreeSet<String>,
    files: BTreeSet<String>,
    kept_still_until: Option<Timestamp>,
}

impl Conflicting {
    fn state(&self) -> State {
        match self.kept_still_until {
            Some(_) => State::KeptStill,
            None if self.heads.is_empty() => State::Free,
            None => State::ConflictedOnce,
        }
    }

    fn moved(&mut self, event: Event, now: Timestamp) {
        let from = self.state();
        let to = match step(from, event) {
            Ok(to) => to,
            Err(illegal) => {
                tracing::warn!(name: "kept_still.illegal", pull_request = self.pull_request, why = %illegal, "kept_still.illegal");
                return;
            }
        };
        let files = self.files.clone();
        self.kept_still_until = (to == State::KeptStill).then(|| {
            self.kept_still_until.unwrap_or_else(|| {
                now.saturating_add(KEPT_STILL_AT_MOST)
                    .unwrap_or(Timestamp::MAX)
            })
        });
        if to == State::Free {
            self.heads.clear();
            self.files.clear();
        }
        tracing::info!(name: "kept_still.moved", machine = State::NAME, pull_request = self.pull_request, from = %from, event = %event, to = %to, files = ?files, until = self.kept_still_until.map(|until| until.to_string()), "kept_still.moved");
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HeldBack {
    behind: u64,
    until: Timestamp,
    files: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct KeptStill {
    first_kept_first: Vec<Conflicting>,
    #[serde(skip)]
    said: BTreeSet<(u64, u64, Timestamp)>,
    #[serde(skip)]
    branch_fails: Option<(String, StackGate)>,
}

impl KeptStill {
    pub(super) fn of_branch(state_dir: &Path, branch: &str) -> KeptStill {
        read_kept(&file(state_dir, branch))
    }

    fn keep(&self, state_dir: &Path, branch: &str) {
        let written = std::fs::create_dir_all(state_dir.join(KEPT_STILL_DIR))
            .map_err(|error| error.to_string())
            .and_then(|()| {
                write_kept(&file(state_dir, branch), self).map_err(|error| error.to_string())
            });
        if let Err(why) = written {
            tracing::warn!(name: "kept_still.not_kept", why, "kept_still.not_kept");
        }
    }

    fn keeps_nothing(&self) -> bool {
        self.first_kept_first
            .iter()
            .all(|one| one.state() != State::KeptStill)
    }

    pub(super) fn branch_fails_at_one_of(&self, commits: &[String]) -> bool {
        let fails = self.branch_fails.as_ref();
        fails.is_some_and(|(tip, _)| commits.contains(tip))
    }

    fn conflicts(&mut self, (number, head): (u64, String), files: Vec<String>, now: Timestamp) {
        let known = &mut self.first_kept_first;
        let at = known.iter().position(|one| one.pull_request == number);
        let at = at.unwrap_or_else(|| {
            known.push(Conflicting {
                pull_request: number,
                ..Conflicting::default()
            });
            known.len() - 1
        });
        let one = &mut known[at];
        one.files.extend(files);
        if one.heads.contains(&head) {
            return;
        }
        let was = one.state();
        one.moved(Event::HeadConflicts, now);
        one.heads.insert(head);
        if was != State::KeptStill {
            let one = known.remove(at);
            known.push(one);
        }
    }

    fn ends(&mut self, now: Timestamp, how: impl Fn(&Conflicting) -> Option<Event>) {
        for one in &mut self.first_kept_first {
            if let Some(event) = how(one) {
                one.moved(event, now);
            }
        }
        self.first_kept_first
            .retain(|one| one.state() != State::Free);
    }

    pub(super) fn held_back(
        &self,
        git: &Git<'_>,
        tree: &Path,
        base: &str,
        (number, head): (u64, &str),
    ) -> Option<HeldBack> {
        let kept_before_its_own = self
            .first_kept_first
            .iter()
            .take_while(|one| one.pull_request != number || one.kept_still_until.is_none());
        for one in kept_before_its_own {
            let Some(until) = one.kept_still_until else {
                continue;
            };
            let since = format!("{base}...{head}");
            let mut args = vec!["--literal-pathspecs", "diff", "--name-only"];
            args.extend(["--no-renames", "-z", &since, "--"]);
            args.extend(one.files.iter().map(String::as_str));
            let changes = match git.run(tree, &args) {
                Ok(changes) => changes,
                Err(why) => {
                    tracing::warn!(name: "kept_still.changes_not_read", pull_request = number, head, why = %why, "kept_still.changes_not_read");
                    return None;
                }
            };
            let files: Vec<String> = changes.split_terminator('\0').map(str::to_owned).collect();
            if !files.is_empty() {
                return Some(HeldBack {
                    behind: one.pull_request,
                    until,
                    files,
                });
            }
        }
        None
    }
}

impl StackLander {
    fn change_kept_still(&mut self, change: impl FnOnce(&mut KeptStill, Timestamp)) {
        let before = self.kept_still.first_kept_first.clone();
        change(&mut self.kept_still, (self.read_clock)());
        if self.kept_still.first_kept_first == before {
            return;
        }
        self.kept_still.keep(&self.state_dir, &self.repo.branch);
        if let Some(conflicts) = &self.conflicts {
            conflicts.keeps_still(self.kept_still.clone());
        }
    }

    fn change_how_the_branch_fails(&mut self, fails: Option<(String, StackGate)>) {
        if self.kept_still.branch_fails == fails {
            return;
        }
        self.kept_still.branch_fails = fails;
        if let Some(conflicts) = &self.conflicts {
            conflicts.keeps_still(self.kept_still.clone());
        }
    }

    pub(super) fn holds_nothing_back_while_the_branch_fails(&mut self, tip: &str, by: StackGate) {
        self.change_how_the_branch_fails(Some((tip.to_owned(), by)));
    }

    pub(super) fn holds_back_again_once_the_branch_passes(&mut self, tip: &str, by: StackGate) {
        let failed = self.kept_still.branch_fails.as_ref();
        if failed.is_some_and(|(at, failed)| at == tip && by >= *failed) {
            self.forgets_that_the_branch_fails();
        }
    }

    pub(super) fn forgets_that_the_branch_fails(&mut self) {
        self.change_how_the_branch_fails(None);
    }

    pub(super) fn branch_under_what_is_held_back<E: From<Error>>(
        &mut self,
        asked: &[Finished],
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Base, E> {
        if self.kept_still.keeps_nothing() {
            return Ok(Base::Passes);
        }
        let (tree, base) = self.at_the_branch()?;
        let known_to_pass = pass_by(&self.passed, &base, StackGate::Full).is_some();
        let mut waits_behind_another =
            |one: &Finished| !self.has_left(one) && self.is_held_back(&tree, &base, one);
        if known_to_pass || !asked.iter().any(&mut waits_behind_another) {
            return Ok(Base::Passes);
        }
        self.passes_alone(&base, StackGate::Full, gate)
    }

    pub(super) fn conflicts_at_this_head(&mut self, one: &Finished, conflicted: &[String]) {
        let settles = |file: &str| self.resolvers.iter().any(|by| by.settles(file));
        let mut files = conflicted.to_vec();
        files.retain(|file| !settles(file));
        if files.is_empty() || self.set_apart.contains_key(&one.key()) {
            return;
        }
        self.change_kept_still(|kept, now| kept.conflicts(one.key(), files, now));
    }

    pub(super) fn counts_conflicts_github_names(
        &mut self,
        not_finished: &[Finished],
    ) -> Result<(), Error> {
        let only_conflicts = |one: &&Finished| {
            let mut but_for_its_conflict = (*one).clone();
            but_for_its_conflict.a_merge_tells_whether_it_conflicts();
            !self.may_land(one) && self.may_land(&but_for_its_conflict)
        };
        let conflicting: Vec<&Finished> = not_finished.iter().filter(only_conflicts).collect();
        if conflicting.is_empty() {
            return Ok(());
        }
        let base = self.fetched_tip()?;
        for one in conflicting {
            match self.conflicts_onto(&base, one.head()) {
                Ok(conflicted) => self.conflicts_at_this_head(one, &conflicted),
                Err(why) => {
                    tracing::warn!(name: "kept_still.conflicts_not_read", pull_request = one.number(), head = one.head(), why = %why, "kept_still.conflicts_not_read");
                }
            }
        }
        Ok(())
    }

    fn conflicts_onto(&self, base: &str, head: &str) -> Result<Vec<String>, Error> {
        let root = &self.repo.root;
        let commit = format!("{head}^{{commit}}");
        if self.git.ran(root, &["cat-file", "-e", &commit])?.code != Some(0) {
            return Ok(Vec::new());
        }
        let mut args = vec!["merge-tree", "--write-tree", "--name-only"];
        args.extend(["--no-messages", "-z", base, head]);
        let ran = self.git.ran(root, &args)?;
        match ran.code {
            Some(0) => Ok(Vec::new()),
            Some(1) => {
                let tree_then_files = ran.stdout.split_terminator('\0');
                Ok(tree_then_files.skip(1).map(str::to_owned).collect())
            }
            _ => Err(crate::git::failed(root, &args, &ran).into()),
        }
    }

    pub(super) fn frees_what_is_set_apart(&mut self, pull_request: u64) {
        self.change_kept_still(|kept, now| {
            kept.ends(now, |one| {
                (one.pull_request == pull_request).then_some(Event::SetApart)
            });
        });
    }

    pub(super) fn frees_what_closed(&mut self, open: &BTreeSet<u64>) {
        if open.len() < LISTED_AT_MOST {
            let closed = |one: &Conflicting| !open.contains(&one.pull_request);
            self.change_kept_still(|kept, now| {
                kept.ends(now, |one| closed(one).then_some(Event::NoLongerOpen));
            });
        }
    }

    pub(super) fn frees_what_landed(&mut self, landed: &[u64]) {
        self.change_kept_still(|kept, now| {
            kept.ends(now, |one| {
                landed.contains(&one.pull_request).then_some(Event::Landed)
            });
        });
    }

    pub(super) fn frees_what_took_too_long(&mut self) {
        self.change_kept_still(|kept, now| {
            kept.ends(now, |one| {
                let until = one.kept_still_until?;
                (until <= now).then_some(Event::LimitPassed)
            });
        });
    }

    pub(super) fn is_held_back(&mut self, tree: &Path, base: &str, one: &Finished) -> bool {
        let on = [base.to_owned()];
        if self.kept_still.keeps_nothing() || self.kept_still.branch_fails_at_one_of(&on) {
            return false;
        }
        let (number, head) = (one.number(), one.head());
        let held = self
            .kept_still
            .held_back(&self.git, tree, base, (number, head));
        let Some(HeldBack {
            behind,
            until,
            files,
        }) = held
        else {
            return false;
        };
        if self.kept_still.said.insert((number, behind, until)) {
            tracing::info!(name: "stack_lander.held_back", pull_request = number, head, behind, until = %until, files = ?files, "stack_lander.held_back");
        }
        true
    }
}

fn file(state_dir: &Path, branch: &str) -> PathBuf {
    let name = format!("{}.json", branch.replace('/', "%2F"));
    state_dir.join(KEPT_STILL_DIR).join(name)
}
