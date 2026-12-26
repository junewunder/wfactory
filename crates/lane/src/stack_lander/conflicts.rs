use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::Timestamp;
use machines::conflict::{Event, State};
use machines::{Machine, settle_command, step};

use super::kept_still::KeptStill;
use super::solved_before::{AsBegun, InTree, SolvedBefore};
use super::{Finished, LISTED_AT_MOST, Merged, StackLander, Stands};
use crate::Error;
use crate::being_checked::Says;
use crate::git::ToolError;
use crate::pull_request::{BesideHead, beside_head, is_ancestor, merging, unmerged};
use crate::resolver::{CleanMerge, Merge, Resolver, Settlement, mend_a_clean_merge, put};
use crate::settle_command::{SettleCommand, settle_command};

pub const STACK_LANDER_CONFLICTS_TREE: &str = "conflicts";
pub const MOST_TRIES_AT_A_CONFLICT: u32 = 8;
pub const FAILED_LOOKS_BORNE: u32 = 3;

type Head = (u64, String);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Made {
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
    made: Option<Made>,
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
                if to != State::Settled {
                    self.made = None;
                }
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
struct StackUnderCheck {
    commit: String,
    base: String,
    on: BTreeSet<Head>,
}

#[derive(Debug, Default)]
struct Board {
    checked: Option<StackUnderCheck>,
    set_apart: BTreeSet<String>,
    conflicts: Vec<Conflict>,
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
                made: None,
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

    pub(super) fn is_checked(&self, commit: &str, base: &str, on: impl Iterator<Item = Head>) {
        self.board().checked = Some(StackUnderCheck {
            commit: commit.to_owned(),
            base: base.to_owned(),
            on: on.collect(),
        });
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

    pub(super) fn first_the_settled(&self, finished: &mut [Finished]) {
        let board = self.board();
        let first: Vec<&String> = board
            .conflicts
            .iter()
            .filter_map(|one| Some((one, one.made.as_ref()?)))
            .flat_map(|(one, made)| made.onto_holds.iter().chain([&one.of.1]))
            .collect();
        finished.sort_by_key(|one| {
            let at = first.iter().position(|head| *head == one.head());
            at.unwrap_or(first.len())
        });
    }

    fn made_for(&self, head: &Head) -> Option<Made> {
        self.board().of(head)?.made.clone()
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
        for one in on {
            if board.of(&one.key()).is_some() {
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

    fn settled(&self, head: &Head, made: Made) {
        let mut board = self.board();
        board.moved(head, Event::BothSidesKept, "");
        if let Some(at) = board.conflicts.iter().position(|one| one.of == *head) {
            let mut settled = board.conflicts.remove(at);
            settled.made = (settled.state == State::Settled).then_some(made);
            board.conflicts.push(settled);
        }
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
        let (tree, mut holds) = self.at_what_lands_next(&mut finished)?;
        self.conflicts
            .last_those_the_command_could_not_run_for(&mut finished);
        let earlier = std::mem::take(&mut self.merged_before);
        let mut before = self.plans.git.head(&tree).map_err(Error::from)?;
        let mut under = (before.clone(), holds.clone());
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
            let merge = (before.clone(), head.1.clone());
            if let Some(commit) = earlier.get(&merge) {
                git.restore(&tree, commit).map_err(Error::from)?;
                self.merged_before.insert(merge, commit.clone());
                holds.push(head.1.clone());
                if self.conflicts.made_for(&head).is_some() {
                    under = (commit.clone(), holds.clone());
                }
                before.clone_from(commit);
                continue;
            }
            self.plans.unmeasured_since_a_gate = true;
            match self.plans.merged_onto(&tree, &before, one, false)? {
                Merged::Onto => {}
                Merged::Conflicts(_) => {
                    if !self
                        .plans
                        .merged_as_settled(&tree, &before, one)
                        .map_err(Error::from)?
                    {
                        let onto =
                            self.the_least_it_conflicts_with(&tree, one, under, (before, holds))?;
                        return self.settles(&tree, one, onto, settle);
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
            if self.conflicts.made_for(&head).is_some() {
                under = (commit.clone(), holds.clone());
            }
            before.clone_from(&commit);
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
        let merged = self.plans.merged_onto(tree, &under.0, one, false)?;
        let least = match merged {
            Merged::Conflicts(_) => under,
            Merged::Onto | Merged::NotWrittenAgain { .. } => all,
        };
        Ok(least)
    }

    fn at_what_lands_next(
        &self,
        finished: &mut Vec<Finished>,
    ) -> Result<(PathBuf, Vec<String>), Error> {
        let (tree, tip, stands) = self.plans.the_tree_and_the_tip()?;
        let git = &self.plans.git;
        let checked = match self.conflicts.board().checked.clone() {
            Some(checked) if !is_ancestor(git, &tree, &checked.commit, &tip)? => Some(checked),
            _ => None,
        };
        let Some(StackUnderCheck { commit, base, on }) = checked else {
            if stands == Stands::WhereverItWasLeft {
                git.restore(&tree, &tip)?;
            }
            return Ok((tree, vec![tip]));
        };
        self.plans.git.restore(&tree, &commit)?;
        finished.retain(|one| !on.contains(&one.key()));
        let on = on.into_iter().map(|(_, head)| head);
        Ok((tree, on.chain([base]).collect()))
    }

    fn can_be_merged(&self, tree: &Path, one: &Finished) -> Result<bool, Error> {
        let beside = beside_head(&self.plans.git, tree, one.head())?;
        Ok(beside == BesideHead::CanBeMerged)
    }

    fn settles<E: From<Error>>(
        &mut self,
        tree: &Path,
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
                let made = Made {
                    onto,
                    onto_holds,
                    commit,
                };
                self.conflicts.settled(&head, made);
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
            git: self.plans.git,
            path: tree,
            head: one.head(),
            base: onto,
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

    pub(super) fn merged_as_settled(
        &self,
        tree: &Path,
        before: &str,
        one: &Finished,
    ) -> Result<bool, ToolError> {
        let made = self
            .conflicts
            .as_ref()
            .and_then(|conflicts| conflicts.made_for(&one.key()));
        let Some(Made {
            onto,
            onto_holds,
            commit,
        }) = made
        else {
            return Ok(false);
        };
        let [files_of_onto, files_before, files] =
            [&onto, before, &commit].map(|commit| format!("{commit}^{{tree}}"));
        let asked = ["rev-parse", &files_of_onto, &files_before, &files];
        let files = self.git.run(tree, &asked)?;
        if let [onto, at_present, settled] = files.lines().collect::<Vec<_>>()[..]
            && onto == at_present
        {
            self.commit_merge(tree, one, before, settled)?;
            return Ok(true);
        }
        let no_longer_fits = |why: &str| {
            if let Some(conflicts) = &self.conflicts {
                conflicts.missed(&one.key());
            }
            tracing::info!(name: "stack_lander.settled_conflict_no_longer_fits", pull_request = one.number(), head = one.head(), settled_onto = onto, onto = before, why, "stack_lander.settled_conflict_no_longer_fits");
        };
        for held in &onto_holds {
            if !is_ancestor(&self.git, tree, held, before)? {
                no_longer_fits(&format!("{held} was under it and is not now"));
                return Ok(false);
            }
        }
        let from = format!("--merge-base={onto}");
        let args = ["merge-tree", "--write-tree", &from, before, &commit];
        let ran = self.git.ran(tree, &args)?;
        let Some(files) = ran.stdout.lines().next().filter(|_| ran.code == Some(0)) else {
            no_longer_fits("what landed since conflicts with it");
            return Ok(false);
        };
        self.commit_merge(tree, one, before, files)?;
        let merge = CleanMerge {
            before,
            merged_in: one.head(),
            base: Some(before),
        };
        if mend_a_clean_merge(&self.git, tree, &merge, &self.resolvers)?.is_some() {
            self.git.restore(tree, before)?;
            return Ok(false);
        }
        Ok(true)
    }
}

impl Merge<'_> {
    fn still_goes_on(&self) -> Result<bool, ToolError> {
        let asked = ["rev-parse", "HEAD", "MERGE_HEAD"];
        let told = self.git.ran(self.path, &asked)?;
        if told.code == Some(0) {
            return Ok(told.stdout.lines().eq([self.head, self.base]));
        }
        if merging(&self.git, self.path)? {
            return Err(crate::git::failed(self.path, &asked, &told));
        }
        Ok(false)
    }

    fn left_undone(
        &self,
        handed: &[String],
        written: &[String],
    ) -> Result<Option<String>, ToolError> {
        if !self.still_goes_on()? {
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
