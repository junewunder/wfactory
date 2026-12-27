use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::Timestamp;
use machines::conflict::{Event, State};
use machines::{Machine, settle_command, step};

use super::kept_still::KeptStill;
use super::solved_before::{AsBegun, InTree, SolvedBefore};
use super::{Finished, LISTED_AT_MOST, Merged, Purpose, StackLander};
use crate::Error;
use crate::being_checked::Says;
use crate::git::ToolError;
use crate::pull_request::{is_ancestor, merging, shares_a_commit, unmerged};
use crate::resolver::{CleanMerge, Merge, Resolver, Settlement, mend_a_clean_merge, put};
use crate::settle_command::{SettleCommand, settle_command};

pub const STACK_LANDER_CONFLICTS_TREE: &str = "conflicts";
pub const MOST_TRIES_AT_A_CONFLICT: u32 = 8;
pub const FAILED_LOOKS_BORNE: u32 = 3;

type Head = (u64, String);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Made {
    of: Head,
    branch: String,
    onto: String,
    onto_holds: Vec<String>,
    commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SettledAgain {
    pub(super) of: Head,
    pub(super) onto: String,
    settling: u64,
}

#[derive(Debug)]
struct Conflict {
    of: Head,
    state: State,
    tries: u32,
    reuses: u32,
    could_not_run: u32,
    ran_for_another_since: bool,
    settles_onto: Option<(u64, String)>,
    missed: bool,
}

impl Conflict {
    fn moved(&mut self, event: Event, why: &str) {
        let from = self.state;
        let (number, head) = &self.of;
        match step(from, event) {
            Ok(to) => {
                self.state = to;
                if to != State::Settling {
                    self.settles_onto = None;
                }
                tracing::info!(name: "conflict.moved", machine = State::NAME, pull_request = number, head, from = %from, event = %event, to = %to, tries = self.tries, reuses = self.reuses, why, "conflict.moved");
            }
            Err(illegal) => {
                tracing::warn!(name: "conflict.illegal", pull_request = number, head, why = %illegal, "conflict.illegal");
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct StackUnderCheck {
    pub(super) commit: String,
    pub(super) base: String,
    pub(super) on: BTreeSet<Head>,
    pub(super) purpose: Purpose,
}

struct LandsNext {
    tree: PathBuf,
    branch: String,
    holds: Vec<String>,
}

#[derive(Debug, Default)]
struct Board {
    checked: Option<StackUnderCheck>,
    set_apart: BTreeSet<String>,
    conflicts: Vec<Conflict>,
    made_newest_last: Vec<Made>,
    never_taken: BTreeSet<String>,
    settles: bool,
    hands_over_at: Option<Timestamp>,
    news: bool,
    kept_still: KeptStill,
    settlings: u64,
}

impl Board {
    fn of(&mut self, head: &Head) -> Option<&mut Conflict> {
        self.conflicts.iter_mut().find(|one| one.of == *head)
    }

    fn moved(&mut self, head: &Head, event: Event, why: &str) {
        self.news = true;
        if self.of(head).is_none() {
            self.conflicts.push(Conflict {
                of: head.clone(),
                state: State::INITIAL,
                tries: 0,
                reuses: 0,
                could_not_run: 0,
                ran_for_another_since: false,
                settles_onto: None,
                missed: false,
            });
        }
        if let Some(conflict) = self.of(head) {
            conflict.moved(event, why);
        }
    }
}

pub(super) struct ToSay {
    in_hand: Vec<String>,
    settles: bool,
    left: Vec<String>,
}

impl ToSay {
    pub(super) fn says(&self) -> Says<'_> {
        Says {
            in_hand: self.in_hand.iter().map(String::as_str).collect(),
            settles_conflicts: self.settles,
            left_to_their_lanes: self.left.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Conflicts(Arc<Mutex<Board>>);

impl Conflicts {
    pub fn new() -> Conflicts {
        Conflicts::default()
    }

    fn board(&self) -> MutexGuard<'_, Board> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn is_checked(&self, stack: StackUnderCheck) {
        self.board().checked = Some(stack);
    }

    pub(super) fn keeps_still(&self, kept_still: KeptStill) {
        self.board().kept_still = kept_still;
    }

    pub(super) fn nothing_is_checked(&self) {
        self.board().checked = None;
    }

    pub(super) fn a_stack_is_checked(&self) -> bool {
        self.board().checked.is_some()
    }

    pub(super) fn sets_apart(&self, head: &str) {
        let mut board = self.board();
        board.news |= board.set_apart.insert(head.to_owned());
    }

    pub(super) fn has_news(&self, now: Timestamp) -> bool {
        let mut board = self.board();
        if board.settles && board.hands_over_at.is_some_and(|at| at <= now) {
            board.settles = false;
            board.news = true;
        }
        board.news
    }

    pub(super) fn to_say(&self) -> ToSay {
        let mut board = self.board();
        board.news = false;
        let heads = |left: bool| {
            let of_its_kind = board
                .conflicts
                .iter()
                .filter(|one| (one.state == State::LeftToItsLane) == left)
                .filter(|one| !board.set_apart.contains(&one.of.1));
            of_its_kind.map(|one| one.of.1.clone()).collect::<Vec<_>>()
        };
        let mut left = heads(true);
        if board.settles {
            left.extend(board.never_taken.union(&board.set_apart).cloned());
        }
        ToSay {
            in_hand: match board.settles {
                true => heads(false),
                false => Vec::new(),
            },
            settles: board.settles,
            left,
        }
    }

    fn made_newest_first(&self) -> Vec<Made> {
        let board = self.board();
        board.made_newest_last.iter().rev().cloned().collect()
    }

    fn made_for(&self, head: &Head) -> Vec<Made> {
        let mut made = self.made_newest_first();
        made.retain(|made| made.of == *head);
        made
    }

    fn keeps_what_was_made_for(&self, open: &BTreeSet<Head>) {
        let mut board = self.board();
        board
            .made_newest_last
            .retain(|made| open.contains(&made.of));
    }

    fn forgets(&self, outgrown: &Made) {
        self.board()
            .made_newest_last
            .retain(|made| made != outgrown);
        self.missed(&outgrown.of);
    }

    fn settles(&self, settles: bool) {
        let mut board = self.board();
        board.news |= board.settles != settles;
        board.settles = settles;
    }

    fn never_takes(&self, heads: BTreeSet<String>) {
        let mut board = self.board();
        board.news |= board.never_taken != heads;
        board.never_taken = heads;
    }

    fn keeps_only(&self, heads: &BTreeSet<Head>) {
        let mut board = self.board();
        let Board {
            conflicts, news, ..
        } = &mut *board;
        for gone in conflicts.iter_mut().filter(|one| !heads.contains(&one.of)) {
            gone.moved(Event::HeadGone, "");
            *news = true;
        }
        conflicts.retain(|one| one.state != State::Gone);
    }

    pub(super) fn landed(&self, on: &[Finished]) {
        let mut board = self.board();
        let landed: BTreeSet<Head> = on.iter().map(Finished::key).collect();
        board
            .made_newest_last
            .retain(|made| !landed.contains(&made.of));
        for one in on {
            let conflict = board.of(&one.key());
            if conflict.is_some_and(|conflict| conflict.state != State::Settling) {
                board.moved(&one.key(), Event::HeadGone, "it landed");
            }
        }
        board.conflicts.retain(|one| one.state != State::Gone);
    }

    fn left_to_its_lane(&self, head: &Head) -> bool {
        let mut board = self.board();
        board.set_apart.contains(&head.1)
            || board
                .of(head)
                .is_some_and(|one| one.state == State::LeftToItsLane)
    }

    fn settles_meanwhile(&self, head: &Head) -> bool {
        self.board().settles && !self.left_to_its_lane(head)
    }

    fn starts(&self, head: &Head, onto: &str) -> bool {
        let mut board = self.board();
        if board
            .of(head)
            .is_some_and(|one| one.state == State::Settled)
        {
            board.moved(head, Event::ConflictsAgain, "");
        }
        let tries = board.of(head).map_or(0, |one| one.tries);
        if tries >= MOST_TRIES_AT_A_CONFLICT {
            board.moved(head, Event::TooManyTries, "");
            return false;
        }
        board.moved(head, Event::Start, "");
        board.settlings += 1;
        let settling = board.settlings;
        if let Some(conflict) = board.of(head) {
            conflict.tries += 1;
            conflict.settles_onto = Some((settling, onto.to_owned()));
        }
        true
    }

    fn missed(&self, head: &Head) {
        if let Some(conflict) = self.board().of(head) {
            conflict.missed = true;
        }
    }

    pub(super) fn settled_again_now(&self) -> Option<SettledAgain> {
        self.board().conflicts.iter().find_map(|one| {
            let (settling, onto) = one.settles_onto.as_ref().filter(|_| one.missed)?;
            Some(SettledAgain {
                of: one.of.clone(),
                onto: onto.clone(),
                settling: *settling,
            })
        })
    }

    fn moved(&self, head: &Head, event: Event, why: &str) {
        self.board().moved(head, event, why);
    }

    fn command_could_not_run(&self, head: &Head, why: &str) {
        let mut board = self.board();
        board.moved(head, Event::Interrupted, why);
        if let Some(conflict) = board.of(head) {
            conflict.tries = conflict.tries.saturating_sub(1);
            conflict.could_not_run += 1;
        }
    }

    fn solved_before(&self, head: &Head) {
        if let Some(conflict) = self.board().of(head) {
            conflict.tries = conflict.tries.saturating_sub(1);
            conflict.reuses += 1;
        }
    }

    fn command_ran_for(&self, head: &Head) {
        for one in &mut self.board().conflicts {
            one.could_not_run *= u32::from(one.of != *head);
            one.ran_for_another_since = one.could_not_run > 0;
        }
    }

    fn only_this_one_stops_the_command(&self, head: &Head) -> bool {
        self.board()
            .of(head)
            .is_some_and(|one| one.ran_for_another_since)
    }

    fn last_those_the_command_could_not_run_for(&self, finished: &mut [Finished]) {
        let mut board = self.board();
        finished.sort_by_key(|one| board.of(&one.key()).map_or(0, |one| one.could_not_run));
    }

    fn settled(&self, made: Made) {
        let mut board = self.board();
        board.moved(&made.of, Event::BothSidesKept, "");
        board
            .made_newest_last
            .retain(|one| one.of != made.of || one.onto != made.onto);
        board.made_newest_last.push(made);
    }

    fn gives_up(&self, head: &Head, why: &str) {
        let mut board = self.board();
        if board
            .of(head)
            .is_some_and(|one| one.state == State::Settled)
        {
            board.moved(head, Event::ConflictsAgain, why);
        }
        board.moved(head, Event::NotSettled, why);
    }

    fn settling_ends(&self, why: &str) {
        let mut board = self.board();
        let settling: Vec<Head> = board
            .conflicts
            .iter()
            .filter(|one| one.state == State::Settling)
            .map(|one| one.of.clone())
            .collect();
        for head in settling {
            board.moved(&head, Event::Interrupted, why);
        }
    }

    fn stops(&self) {
        self.settling_ends("nothing settles conflicts any more");
        let mut board = self.board();
        board.conflicts.retain(|one| one.state != State::Waiting);
        board.settles = false;
        board.news = true;
    }
}

pub struct ToSettle<'a> {
    pub tree: &'a Path,
    pub pull_request: u64,
    pub head: &'a str,
    pub onto: &'a str,
    pub conflicted: &'a [String],
    pub reused: &'a [String],
    pub free_a_low_disk_before_the_start: &'a dyn Fn(),
}

impl ToSettle<'_> {
    pub fn was_all_solved_before(&self) -> bool {
        self.conflicted.is_empty()
    }
}

struct Begun {
    written: Vec<String>,
    handed: Vec<String>,
}

struct BothSides {
    commit: String,
    all_solved_before: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settling {
    BothSidesKept,
    NotSettled { why: String },
    CouldNotRun { why: String },
    Interrupted { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Turn {
    NothingToSettle,
    Settled { pull_request: u64 },
    LeftToItsLane { pull_request: u64, why: String },
    CouldNotRun { why: String },
    Interrupted { why: String },
}

pub struct ConflictSettler {
    plans: StackLander,
    conflicts: Conflicts,
    merged_before: BTreeMap<(String, String), String>,
    failed_looks: u32,
    command: SettleCommand,
    solved_before: Option<SolvedBefore>,
    outgrown_looked_for_at: Option<String>,
}

impl Drop for ConflictSettler {
    fn drop(&mut self) {
        self.conflicts.stops();
        self.command_ends();
    }
}

impl ConflictSettler {
    pub fn new(as_it_lands: StackLander, conflicts: Conflicts) -> ConflictSettler {
        let command = settle_command(&as_it_lands.state_dir);
        let mut settler = ConflictSettler {
            plans: StackLander {
                tree_name: STACK_LANDER_CONFLICTS_TREE,
                may_have_said_so: std::cell::Cell::new(false),
                conflicts: Some(conflicts.clone()),
                ..as_it_lands
            },
            conflicts,
            merged_before: BTreeMap::new(),
            failed_looks: 0,
            command,
            solved_before: None,
            outgrown_looked_for_at: None,
        };
        settler.command_ends();
        settler
    }

    pub fn reuses_solutions(mut self) -> ConflictSettler {
        let branch = &self.plans.repo.branch;
        self.solved_before = Some(SolvedBefore::of_branch(&self.plans.state_dir, branch));
        self
    }

    fn command_moved(&mut self, event: settle_command::Event, why: &str, began: Timestamp) {
        let now = (self.plans.read_clock)();
        let state_dir = &self.plans.state_dir;
        self.command.moved(event, why, (began, now), state_dir);
        self.conflicts.board().hands_over_at = self.command.hands_over_at();
    }

    fn hands_conflicts_over(&self) -> bool {
        let at = self.command.hands_over_at();
        at.is_some_and(|at| at <= (self.plans.read_clock)())
    }

    fn command_ends(&mut self) {
        let now = (self.plans.read_clock)();
        self.command_moved(settle_command::Event::LanderEnded, "", now);
    }

    pub fn turn<E: From<Error>>(
        &mut self,
        settle: &mut dyn FnMut(&ToSettle<'_>) -> Result<Settling, E>,
    ) -> Result<Turn, E> {
        let turned = self.settles_the_first_conflict(settle);
        match &turned {
            Ok(_) => self.failed_looks = 0,
            Err(_) => self.look_failed(),
        }
        turned
    }

    pub fn look_failed(&mut self) {
        self.conflicts.settling_ends("the look at it failed");
        self.failed_looks += 1;
        if self.failed_looks >= FAILED_LOOKS_BORNE {
            self.conflicts.stops();
        }
    }

    fn settles_the_first_conflict<E: From<Error>>(
        &mut self,
        settle: &mut dyn FnMut(&ToSettle<'_>) -> Result<Settling, E>,
    ) -> Result<Turn, E> {
        self.plans.keep_the_tree_within_its_bound();
        let (mut finished, not_finished) = self.plans.finished_and_not()?;
        let all_are_listed = finished.len() + not_finished.len() < LISTED_AT_MOST;
        if all_are_listed && let Some(solved_before) = &self.solved_before {
            let open = finished.iter().chain(&not_finished);
            solved_before.keeps_only(&open.map(Finished::number).collect());
        }
        if all_are_listed {
            let open = finished.iter().chain(&not_finished);
            self.conflicts
                .keeps_what_was_made_for(&open.map(Finished::key).collect());
        }
        let waits_in_a_lane = not_finished.iter().filter(|one| {
            !one.is_cross_repository && one.head_ref_name.starts_with(tracker::BRANCH_PREFIX)
        });
        self.conflicts
            .never_takes(waits_in_a_lane.map(|one| one.head().to_owned()).collect());
        let heads = finished.iter().map(Finished::key).collect();
        self.conflicts.keeps_only(&heads);
        if self.failed_looks < FAILED_LOOKS_BORNE {
            self.conflicts
                .settles(all_are_listed && !self.hands_conflicts_over());
        }
        let Some(LandsNext {
            tree,
            branch,
            mut holds,
        }) = self.at_what_lands_next(&mut finished)?
        else {
            return Ok(Turn::NothingToSettle);
        };
        self.conflicts
            .last_those_the_command_could_not_run_for(&mut finished);
        let earlier = std::mem::take(&mut self.merged_before);
        let mut under = (
            self.plans.git.head(&tree).map_err(Error::from)?,
            holds.clone(),
        );
        let kept_still = self.conflicts.board().kept_still.clone();
        let onto = under.0.clone();
        let branch_fails = kept_still.branch_fails_at_one_of(&holds);
        for one in &finished {
            let head = one.key();
            if self.conflicts.left_to_its_lane(&head) || !self.can_be_merged(&tree, one)? {
                continue;
            }
            let is_held_back = || {
                let git = &self.plans.git;
                let held = kept_still.held_back(git, &tree, &onto, (head.0, &head.1));
                held.is_some()
            };
            if !branch_fails && is_held_back() {
                continue;
            }
            let git = self.plans.git;
            let before = git.head(&tree).map_err(Error::from)?;
            let merge = (before.clone(), head.1.clone());
            if let Some(commit) = earlier.get(&merge) {
                git.restore(&tree, commit).map_err(Error::from)?;
                self.merged_before.insert(merge, commit.clone());
                holds.push(head.1.clone());
                if !self.conflicts.made_for(&head).is_empty() {
                    under = (commit.clone(), holds.clone());
                }
                continue;
            }
            self.plans.unmeasured_since_a_gate = true;
            match self.plans.merged_onto(&tree, one, false)? {
                Merged::Onto => {}
                Merged::Conflicts(_) => {
                    if !self
                        .plans
                        .merged_as_settled(&tree, one, Purpose::ToLand)
                        .map_err(Error::from)?
                    {
                        let onto =
                            self.the_least_it_conflicts_with(&tree, one, under, (before, holds))?;
                        return self.settles((&tree, &branch), one, onto, settle);
                    }
                }
                Merged::NotWrittenAgain { why, .. } => {
                    self.conflicts
                        .gives_up(&head, &self.plans.without_paths(&why));
                    continue;
                }
            }
            let commit = git.head(&tree).map_err(Error::from)?;
            holds.push(head.1.clone());
            if !self.conflicts.made_for(&head).is_empty() {
                under = (commit.clone(), holds.clone());
            }
            self.merged_before.insert(merge, commit);
        }
        Ok(Turn::NothingToSettle)
    }

    fn the_least_it_conflicts_with(
        &self,
        tree: &Path,
        one: &Finished,
        under: (String, Vec<String>),
        all: (String, Vec<String>),
    ) -> Result<(String, Vec<String>), Error> {
        if under.0 == all.0 {
            return Ok(all);
        }
        self.plans.git.restore(tree, &under.0)?;
        let merged = self.plans.merged_onto(tree, one, false)?;
        let least = match merged {
            Merged::Conflicts(_) => under,
            Merged::Onto | Merged::NotWrittenAgain { .. } => all,
        };
        self.plans.git.restore(tree, &least.0)?;
        Ok(least)
    }

    fn at_what_lands_next(
        &mut self,
        finished: &mut Vec<Finished>,
    ) -> Result<Option<LandsNext>, Error> {
        let (tree, tip) = self.plans.at_the_branch()?;
        self.forgets_what_the_branch_outgrew(&tree, &tip)?;
        let checked = self.conflicts.board().checked.clone();
        let the_branch_alone = |tree| LandsNext {
            tree,
            branch: tip.clone(),
            holds: vec![tip.clone()],
        };
        let Some(StackUnderCheck {
            commit,
            base,
            on,
            purpose,
        }) = checked
        else {
            return Ok(Some(the_branch_alone(tree)));
        };
        if is_ancestor(&self.plans.git, &tree, &commit, &tip)? {
            return Ok(Some(the_branch_alone(tree)));
        }
        if purpose == Purpose::FindsACulprit {
            return Ok(None);
        }
        self.plans.git.restore(&tree, &commit)?;
        finished.retain(|one| !on.contains(&one.key()));
        let on = on.into_iter().map(|(_, head)| head);
        Ok(Some(LandsNext {
            tree,
            holds: on.chain([base.clone()]).collect(),
            branch: base,
        }))
    }

    fn forgets_what_the_branch_outgrew(&mut self, tree: &Path, tip: &str) -> Result<(), Error> {
        if self.outgrown_looked_for_at.as_deref() == Some(tip) {
            return Ok(());
        }
        for made in self.conflicts.made_newest_first() {
            if !self.plans.may_fit_again(tree, tip, &made)? {
                made.no_longer_fits(tip, "the branch holds what conflicts with it");
                self.conflicts.forgets(&made);
            }
        }
        self.outgrown_looked_for_at = Some(tip.to_owned());
        Ok(())
    }

    fn can_be_merged(&self, tree: &Path, one: &Finished) -> Result<bool, Error> {
        let git = &self.plans.git;
        let commit = format!("{}^{{commit}}", one.head());
        let known = git.ran(tree, &["rev-parse", "--verify", "--quiet", &commit])?;
        Ok(known.code == Some(0)
            && !is_ancestor(git, tree, one.head(), "HEAD")?
            && shares_a_commit(git, tree, one.head(), "HEAD")?)
    }

    fn settles<E: From<Error>>(
        &mut self,
        (tree, branch): (&Path, &str),
        one: &Finished,
        (onto, onto_holds): (String, Vec<String>),
        settle: &mut dyn FnMut(&ToSettle<'_>) -> Result<Settling, E>,
    ) -> Result<Turn, E> {
        let head = one.key();
        let pull_request = one.number();
        let began = (self.plans.read_clock)();
        if let Some(last) = self.command.cannot_run()
            && began < last.until
        {
            let why = last.why.clone();
            return Ok(Turn::CouldNotRun { why });
        }
        if !self.conflicts.starts(&head, &onto) {
            return Ok(Turn::LeftToItsLane {
                pull_request,
                why: format!("it conflicted again after {MOST_TRIES_AT_A_CONFLICT} tries"),
            });
        }
        let ended = self.both_sides_kept(tree, one, &onto, settle)?;
        let only_for_this_one = self.conflicts.only_this_one_stops_the_command(&head);
        match &ended {
            Err(Settling::CouldNotRun { .. }) if only_for_this_one => {}
            Err(Settling::CouldNotRun { why }) => {
                let why = self.plans.without_paths(why);
                self.command_moved(settle_command::Event::CouldNotRun, &why, began);
                if self.hands_conflicts_over() {
                    self.conflicts.settles(false);
                }
            }
            Err(Settling::Interrupted { .. }) => {}
            Ok(BothSides {
                all_solved_before: true,
                ..
            }) => self.conflicts.solved_before(&head),
            Ok(_) | Err(_) => {
                self.command_moved(settle_command::Event::Judged, "", began);
                self.conflicts.command_ran_for(&head);
            }
        }
        Ok(match ended {
            Ok(BothSides { commit, .. }) => {
                self.conflicts.settled(Made {
                    of: head,
                    branch: branch.to_owned(),
                    onto,
                    onto_holds,
                    commit,
                });
                Turn::Settled { pull_request }
            }
            Err(Settling::CouldNotRun { why }) if !only_for_this_one => {
                self.conflicts.command_could_not_run(&head, &why);
                Turn::CouldNotRun { why }
            }
            Err(Settling::Interrupted { why }) => {
                self.conflicts.moved(&head, Event::Interrupted, &why);
                Turn::Interrupted { why }
            }
            Err(Settling::NotSettled { why } | Settling::CouldNotRun { why }) => {
                let why = self.plans.without_paths(&why);
                self.conflicts.moved(&head, Event::NotSettled, &why);
                Turn::LeftToItsLane { pull_request, why }
            }
            Err(Settling::BothSidesKept) => Turn::NothingToSettle,
        })
    }

    fn both_sides_kept<E: From<Error>>(
        &self,
        tree: &Path,
        one: &Finished,
        onto: &str,
        settle: &mut dyn FnMut(&ToSettle<'_>) -> Result<Settling, E>,
    ) -> Result<Result<BothSides, Settling>, E> {
        let merge = Merge {
            git: self.plans.git.with_commits(&self.plans.repo.commits),
            path: tree,
            head: one.head(),
            base: onto,
            waits_to_be_committed: false,
        };
        let begun = self.begins(&merge).map_err(Error::from)?;
        let solved_before = self.solved_before.as_ref();
        let Some(solved_before) = solved_before.filter(|_| !begun.handed.is_empty()) else {
            let ended = self.ends(&merge, one, &begun, (&begun.handed, &[]), settle)?;
            return Ok(ended.map(|commit| BothSides {
                commit,
                all_solved_before: false,
            }));
        };
        let at = InTree {
            git: &self.plans.git,
            tree,
        };
        let as_begun = at.as_begun(&begun.handed).map_err(Error::from)?;
        let ended = self.solved_again_or_settled(
            &merge,
            one,
            (&begun, &as_begun),
            (solved_before, at),
            settle,
        )?;
        if ended.is_ok() {
            let resolvers = &self.plans.resolvers;
            let written = |file: &str| resolvers.iter().any(|by| by.writes(file));
            solved_before
                .keeps(one.number(), &as_begun, &begun.handed, written, at)
                .map_err(Error::from)?;
        }
        Ok(ended)
    }

    fn solved_again_or_settled<E: From<Error>>(
        &self,
        merge: &Merge<'_>,
        one: &Finished,
        (begun, as_begun): (&Begun, &AsBegun),
        (solved_before, at): (&SolvedBefore, InTree<'_>),
        settle: &mut dyn FnMut(&ToSettle<'_>) -> Result<Settling, E>,
    ) -> Result<Result<BothSides, Settling>, E> {
        let number = one.number();
        let solved = solved_before
            .solves(number, as_begun, &begun.handed, at)
            .map_err(Error::from)?;
        if !solved.files.is_empty() {
            put(&merge.git, merge.path, &solved.staged).map_err(Error::from)?;
            let left: Vec<String> = begun
                .handed
                .iter()
                .filter(|file| !solved.files.contains(file))
                .cloned()
                .collect();
            let ended = self.ends(merge, one, begun, (&left, &solved.files), settle)?;
            let why = match &ended {
                Ok(_) | Err(Settling::BothSidesKept) => String::new(),
                Err(
                    Settling::NotSettled { why }
                    | Settling::CouldNotRun { why }
                    | Settling::Interrupted { why },
                ) => self.plans.without_paths(why),
            };
            tracing::info!(name: "conflict.reused", pull_request = number, head = one.head(), reused = solved.files.join(", "), left = left.join(", "), compiled = ended.is_ok(), why, "conflict.reused");
            if matches!(ended, Err(Settling::NotSettled { .. })) {
                solved_before.offers_no_more(number, as_begun, &solved.files);
            }
            let goes_to_a_session = left.is_empty()
                && matches!(
                    ended,
                    Err(Settling::NotSettled { .. } | Settling::CouldNotRun { .. })
                );
            if !goes_to_a_session {
                return Ok(ended.map(|commit| BothSides {
                    commit,
                    all_solved_before: left.is_empty(),
                }));
            }
            self.begins(merge).map_err(Error::from)?;
        }
        let ended = self.ends(merge, one, begun, (&begun.handed, &[]), settle)?;
        Ok(ended.map(|commit| BothSides {
            commit,
            all_solved_before: false,
        }))
    }

    fn begins(&self, merge: &Merge<'_>) -> Result<Begun, ToolError> {
        let resolvers = &self.plans.resolvers;
        let Settlement { conflicted, .. } = merge.settle_with(resolvers, |_| {})?;
        let (written, handed) = conflicted
            .into_iter()
            .partition(|file| resolvers.iter().any(|by| by.writes(file)));
        Ok(Begun { written, handed })
    }

    fn ends<E: From<Error>>(
        &self,
        merge: &Merge<'_>,
        one: &Finished,
        Begun { written, handed }: &Begun,
        (conflicted, reused): (&[String], &[String]),
        settle: &mut dyn FnMut(&ToSettle<'_>) -> Result<Settling, E>,
    ) -> Result<Result<String, Settling>, E> {
        let tree = merge.path;
        let writes_again = || {
            merge
                .write_the_files_again(&self.plans.resolvers, written)
                .map_err(Error::from)
        };
        let nothing_is_left = conflicted.is_empty();
        if nothing_is_left {
            if let Some(why) = writes_again()? {
                return Ok(Err(Settling::NotSettled { why }));
            }
            merge.leaves_only_what_is_staged().map_err(Error::from)?;
        }
        if !handed.is_empty() {
            let said = settle(&ToSettle {
                tree,
                pull_request: one.number(),
                head: one.head(),
                onto: merge.base,
                conflicted,
                reused,
                free_a_low_disk_before_the_start: &|| self.plans.remove_ignored_files_if(false),
            })?;
            if said != Settling::BothSidesKept {
                return Ok(Err(said));
            }
        }
        let faults = merge.left_undone(handed, written).map_err(Error::from)?;
        if let Some(why) = faults {
            return Ok(Err(Settling::NotSettled { why }));
        }
        if !nothing_is_left && let Some(why) = writes_again()? {
            return Ok(Err(Settling::NotSettled { why }));
        }
        let files = self
            .plans
            .git
            .run(tree, &["write-tree"])
            .map_err(Error::from)?;
        let commit = self
            .plans
            .commit_merge(tree, one, merge.base, &files)
            .map_err(Error::from)?;
        Ok(Ok(commit))
    }
}

impl StackLander {
    pub(super) fn settles_it_meanwhile(&self, one: &Finished) -> bool {
        let conflicts = self.conflicts.as_ref();
        conflicts.is_some_and(|conflicts| conflicts.settles_meanwhile(&one.key()))
    }

    pub(super) fn puts_the_settled_first(&self, finished: &mut [Finished]) {
        let Some(conflicts) = &self.conflicts else {
            return;
        };
        let newest_first = conflicts.made_newest_first();
        let mut first_last_first: Vec<&String> = Vec::new();
        let mut placed: BTreeSet<&Head> = BTreeSet::new();
        for made in &newest_first {
            let waits = finished.iter().any(|one| one.key() == made.of);
            if !waits || !placed.insert(&made.of) {
                continue;
            }
            let others = newest_first.iter().filter(|other| other.of == made.of);
            let used = others
                .clone()
                .find(|other| others.clone().count() == 1 || self.can_be_under(other, finished))
                .unwrap_or(made);
            first_last_first.push(&used.of.1);
            first_last_first.extend(used.onto_holds.iter().rev());
        }
        let first: Vec<&String> = first_last_first.into_iter().rev().collect();
        finished.sort_by_key(|one| {
            let at = first.iter().position(|head| *head == one.head());
            at.unwrap_or(first.len())
        });
    }

    fn can_be_under(&self, made: &Made, finished: &[Finished]) -> bool {
        let tip = format!("refs/remotes/{}/{}", self.repo.remote, self.repo.branch);
        made.onto_holds.iter().all(|held| {
            finished.iter().any(|one| one.head() == held)
                || is_ancestor(&self.git, &self.repo.root, held, &tip).unwrap_or(false)
        })
    }

    fn first_not_under<'m>(
        &self,
        tree: &Path,
        onto: &str,
        made: &'m Made,
    ) -> Result<Option<&'m String>, ToolError> {
        for held in &made.onto_holds {
            if !is_ancestor(&self.git, tree, held, onto)? {
                return Ok(Some(held));
            }
        }
        Ok(None)
    }

    fn merged_files(
        &self,
        tree: &Path,
        base_commit: &str,
        side_commits: [&str; 2],
    ) -> Result<(bool, String), ToolError> {
        let base = format!("--merge-base={base_commit}");
        let [ours, theirs] = side_commits;
        let args = ["merge-tree", "--write-tree", &base, ours, theirs];
        let ran = self.git.ran(tree, &args)?;
        match (ran.code, ran.stdout.lines().next()) {
            (Some(code @ (0 | 1)), Some(files)) => Ok((code == 0, files.to_owned())),
            _ => Err(crate::git::failed(tree, &args, &ran)),
        }
    }

    fn carried(&self, tree: &Path, onto: &str, made: &Made) -> Result<Option<String>, ToolError> {
        let (clean, files) = self.merged_files(tree, &made.onto, [onto, &made.commit])?;
        Ok(clean.then_some(files))
    }

    fn landed_part_of_its_stack(
        &self,
        tree: &Path,
        tip: &str,
        made: &Made,
    ) -> Result<String, ToolError> {
        let above_the_branch = format!("{}..{}", made.branch, made.onto);
        let args = ["rev-list", "--first-parent", "--parents", "--reverse"];
        let merges = self
            .git
            .run(tree, &[&args[..], &[&above_the_branch]].concat())?;
        let mut landed = made.branch.as_str();
        for merge in merges.lines() {
            let mut commits = merge.split(' ');
            let (Some(commit), Some(merged_in)) = (commits.next(), commits.nth(1)) else {
                break;
            };
            if !is_ancestor(&self.git, tree, merged_in, tip)? {
                break;
            }
            landed = commit;
        }
        Ok(landed.to_owned())
    }

    fn may_fit_again(&self, tree: &Path, tip: &str, made: &Made) -> Result<bool, ToolError> {
        let landed = self.landed_part_of_its_stack(tree, tip, made)?;
        let (clean, files) = self.merged_files(tree, &landed, [tip, &made.onto])?;
        if !clean {
            return Ok(self.carried(tree, tip, made)?.is_some());
        }
        let message = "Merge the stack a conflict was settled onto into what landed since";
        let stack_on_tip = self.merge_commit(tree, &files, [tip, &made.onto], message)?;
        Ok(self.carried(tree, &stack_on_tip, made)?.is_some())
    }

    pub(super) fn merged_as_settled(
        &self,
        tree: &Path,
        one: &Finished,
        purpose: Purpose,
    ) -> Result<bool, ToolError> {
        let Some(conflicts) = &self.conflicts else {
            return Ok(false);
        };
        let newest_first = conflicts.made_for(&one.key());
        if newest_first.is_empty() {
            return Ok(false);
        }
        let before = self.git.head(tree)?;
        let files_of = |commit: &str| {
            let files = format!("{commit}^{{tree}}");
            self.git.run(tree, &["rev-parse", "--verify", &files])
        };
        let files_before = files_of(&before)?;
        for made in &newest_first {
            if files_of(&made.onto)? == files_before {
                self.commit_merge(tree, one, &before, &files_of(&made.commit)?)?;
                return Ok(true);
            }
        }
        let mut misfit = None;
        for made in &newest_first {
            if let Some(held) = self.first_not_under(tree, &before, made)? {
                misfit.get_or_insert((made, format!("{held} was under it and is not now")));
                continue;
            }
            let Some(files) = self.carried(tree, &before, made)? else {
                let why = String::from("what landed since conflicts with it");
                misfit.get_or_insert((made, why));
                continue;
            };
            self.commit_merge(tree, one, &before, &files)?;
            let merge = CleanMerge {
                before: &before,
                merged_in: one.head(),
                base: Some(&before),
            };
            if mend_a_clean_merge(&self.git, tree, &merge, &self.resolvers)?.is_none() {
                return Ok(true);
            }
            self.git.restore(tree, &before)?;
        }
        if purpose == Purpose::ToLand
            && let Some((made, why)) = misfit
        {
            made.no_longer_fits(&before, &why);
            conflicts.missed(&one.key());
        }
        Ok(false)
    }
}

impl Made {
    fn no_longer_fits(&self, onto: &str, why: &str) {
        let (number, head) = &self.of;
        tracing::info!(name: "stack_lander.settled_conflict_no_longer_fits", pull_request = number, head, settled_onto = self.onto, onto, why, "stack_lander.settled_conflict_no_longer_fits");
    }
}

impl Merge<'_> {
    fn left_undone(
        &self,
        handed: &[String],
        written: &[String],
    ) -> Result<Option<String>, ToolError> {
        let named = |commit: &str| self.git.run(self.path, &["rev-parse", "--verify", commit]);
        if !merging(&self.git, self.path)?
            || named("HEAD")? != self.head
            || named("MERGE_HEAD")? != self.base
        {
            return Ok(Some(String::from(
                "it ended the merge: settle the files, stage them and commit nothing",
            )));
        }
        let mut faults: Vec<String> = Vec::new();
        for file in handed {
            if let Err(why) = self.left_by_resolver(file)? {
                faults.push(format!("{file}: {why}"));
            }
        }
        for file in unmerged(&self.git, self.path)? {
            if !handed.contains(&file) && !written.contains(&file) {
                faults.push(format!("{file} is unmerged"));
            }
        }
        let unstaged = self.git.run(
            self.path,
            &["ls-files", "--modified", "--others", "--exclude-standard"],
        )?;
        for file in unstaged.lines().collect::<BTreeSet<_>>() {
            if !written.iter().any(|one| one == file) {
                faults.push(format!(
                    "{file} is changed and not staged: stage it with git add"
                ));
            }
        }
        Ok((!faults.is_empty()).then(|| faults.join("; ")))
    }

    fn write_the_files_again(
        &self,
        resolvers: &[Resolver],
        written: &[String],
    ) -> Result<Option<String>, ToolError> {
        self.write_again(resolvers, written, &mut Vec::new(), &|_| {})
    }

    fn leaves_only_what_is_staged(&self) -> Result<(), ToolError> {
        self.git
            .run(self.path, &["checkout-index", "-q", "-f", "-a"])?;
        self.git.run(self.path, &["clean", "-q", "-f", "-d"])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Git;
    use crate::latest_checks::tests::{GATE, listed};
    use crate::{Gh, Repo, VirtualClock};

    struct ConflictInList {
        dir: tempfile::TempDir,
        one: Finished,
        branch: String,
        settler: ConflictSettler,
    }

    impl ConflictInList {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let tree = dir.path();
            let clock = VirtualClock::new(Timestamp::UNIX_EPOCH);
            let plans = StackLander::new(Gh::on(clock), Repo::new(tree), &tree.join(".git"), GATE);
            let git = plans.git;
            git.run(tree, &["init", "-q"]).unwrap();
            let base = commit(git, tree, "list.txt", "first");
            let mut one: Finished = serde_json::from_value(listed(vec![])).unwrap();
            one.viewed.head_ref_oid = commit(git, tree, "list.txt", "two");
            git.restore(tree, &base).unwrap();
            let branch = commit(git, tree, "list.txt", "one");
            let settler = ConflictSettler::new(plans, Conflicts::new());
            Self {
                dir,
                one,
                branch,
                settler,
            }
        }

        fn try_with(&mut self, mut by: impl FnMut(&ToSettle<'_>) -> Settling) -> Turn {
            self.settler
                .settles(
                    (self.dir.path(), &self.branch),
                    &self.one,
                    (self.branch.clone(), vec![self.branch.clone()]),
                    &mut |asked| Ok::<_, Error>(by(asked)),
                )
                .unwrap()
        }

        fn solved_before() -> Self {
            let mut case = Self::new();
            case.settler = case.settler.reuses_solutions();
            assert_eq!(case.try_with(keeps_both), SETTLED);
            let plans = &case.settler.plans;
            let tree = case.dir.path();
            plans.git.restore(tree, &case.branch).unwrap();
            case.branch = commit(plans.git, tree, "other", "unrelated");
            case
        }
    }

    const SETTLED: Turn = Turn::Settled { pull_request: 1 };

    fn commit(git: Git<'_>, tree: &Path, file: &str, text: &str) -> String {
        std::fs::write(tree.join(file), text).unwrap();
        git.commit_all(tree, text).unwrap();
        git.head(tree).unwrap()
    }

    fn keeps_both(asked: &ToSettle<'_>) -> Settling {
        std::fs::write(asked.tree.join("list.txt"), "both").unwrap();
        Git::limited_to(crate::DEFAULT_GIT_LIMIT)
            .run(asked.tree, &["add", "list.txt"])
            .unwrap();
        Settling::BothSidesKept
    }

    #[test]
    fn a_settlement_survives_unrelated_changes_but_each_new_conflict_costs_a_try() {
        let mut case = ConflictInList::new();
        for _ in 2..MOST_TRIES_AT_A_CONFLICT {
            let ended = case.try_with(|_| Settling::Interrupted { why: String::new() });
            assert!(matches!(ended, Turn::Interrupted { .. }), "{ended:?}");
        }
        for again in ["another", "one more"] {
            assert_eq!(case.try_with(keeps_both), SETTLED);
            let made = case.settler.conflicts.made_for(&case.one.key()).remove(0);
            let tree = case.dir.path();
            let plans = &case.settler.plans;
            plans.git.restore(tree, &case.branch).unwrap();
            let other = commit(plans.git, tree, "other", again);
            assert!(
                plans.may_fit_again(tree, &other, &made).unwrap(),
                "keep the settlement across unrelated changes"
            );
            case.branch = commit(plans.git, tree, "list.txt", again);
            assert!(
                !plans.may_fit_again(tree, &case.branch, &made).unwrap(),
                "forget the settlement when the branch conflicts with it"
            );
        }
        assert!(matches!(
            case.try_with(|_| panic!("it is tried once more")),
            Turn::LeftToItsLane { .. }
        ));
    }

    #[test]
    fn a_failed_check_discards_the_solution_but_one_that_cannot_run_keeps_it() {
        for cannot_run in [false, true] {
            let mut case = ConflictInList::solved_before();
            let mut checks = Vec::new();
            let mut commands = Vec::new();
            let ended = case.try_with(|asked| {
                if asked.was_all_solved_before() {
                    checks.push(asked.reused.to_vec());
                    if cannot_run {
                        return Settling::CouldNotRun {
                            why: String::from("exit code 127"),
                        };
                    }
                    return Settling::NotSettled {
                        why: String::from("missing field"),
                    };
                }
                commands.push(asked.conflicted.to_vec());
                let list = std::fs::read_to_string(asked.tree.join("list.txt")).unwrap();
                assert!(list.contains("<<<<<<<"), "{list}");
                Settling::Interrupted { why: String::new() }
            });
            assert!(matches!(ended, Turn::Interrupted { .. }), "{ended:?}");
            assert_eq!(checks, [["list.txt"]]);
            assert_eq!(commands, [["list.txt"]]);
            let ended = case.try_with(|asked| {
                if asked.was_all_solved_before() {
                    checks.push(asked.reused.to_vec());
                    Settling::BothSidesKept
                } else {
                    commands.push(asked.conflicted.to_vec());
                    keeps_both(asked)
                }
            });
            assert_eq!(ended, SETTLED);
            assert_eq!(
                checks.len(),
                1 + usize::from(cannot_run),
                "reuse only after a missing check"
            );
            assert_eq!(commands.len(), 1 + usize::from(!cannot_run));
        }
    }

    #[test]
    fn an_unfinished_merge_is_left_to_its_lane_without_a_settlement() {
        let mut case = ConflictInList::new();
        let git = case.settler.plans.git;
        type LeavesUnfinished = fn(&ToSettle<'_>, Git<'_>);
        let ways: [(&str, LeavesUnfinished); 5] = [
            ("unmerged", |_, _| {}),
            ("ended the merge", |asked, git| {
                keeps_both(asked);
                git.commit_all(asked.tree, "settled").unwrap();
            }),
            ("ended the merge", |asked, git| {
                git.run(asked.tree, &["merge", "--abort"]).unwrap();
            }),
            ("list.txt is changed and not staged", |asked, _| {
                keeps_both(asked);
                std::fs::write(asked.tree.join("list.txt"), "edited later").unwrap();
            }),
            ("moved-here.txt is changed and not staged", |asked, _| {
                keeps_both(asked);
                std::fs::write(asked.tree.join("moved-here.txt"), "text").unwrap();
            }),
        ];
        for (number, (says, way)) in (1..).zip(ways) {
            case.one.viewed.number = number;
            let left = case.try_with(|asked| {
                way(asked, git);
                Settling::BothSidesKept
            });
            let Turn::LeftToItsLane { pull_request, why } = left else {
                panic!("{says}: it was taken");
            };
            assert_eq!(pull_request, number, "{says}");
            assert!(why.contains(says), "{says}: {why}");
            assert!(
                case.settler.conflicts.made_for(&case.one.key()).is_empty(),
                "never stack an unfinished merge"
            );
            assert!(
                !case
                    .settler
                    .plans
                    .merged_as_settled(case.dir.path(), &case.one, Purpose::ToLand)
                    .unwrap(),
                "leave an unfinished merge out of the stack"
            );
        }
    }
}
