use std::collections::{BTreeMap, BTreeSet};

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::known_branch::{Event as Change, State};
use serde::{Deserialize, Serialize};

use super::sight::{Place, Sight};

const MAY_STILL_RUN_FOR: SignedDuration = SignedDuration::from_hours(1);
const FORGOTTEN_AFTER: SignedDuration = SignedDuration::from_hours(24);

pub type Sights = BTreeMap<String, Sight>;
pub type SwitchedByAnother<'a> = &'a dyn Fn(&str, &str) -> bool;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    trees: BTreeMap<String, Tree>,
    running: Vec<Running>,
    #[serde(skip)]
    moves: Vec<Move>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    work_tree: String,
    from: State,
    event: Change,
    to: State,
}

impl Move {
    pub fn log(&self) {
        let Move {
            work_tree,
            from,
            event,
            to,
        } = self;
        tracing::info!(name: "known_branch.moved", machine = State::NAME, work_tree, from = %from, event = %event, to = %to, "known_branch.moved");
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Tree {
    state: String,
    left_on: Place,
    switched_by_its_git: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Running {
    of: Caller,
    since: Timestamp,
    stands: Stands,
    may_switch: BTreeSet<String>,
    written_then: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stands {
    InFront,
    FollowedByAnother,
    InTheBackground,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caller {
    pub call: Option<String>,
    pub subagent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Begun {
    pub by: Caller,
    pub may_switch: BTreeSet<String>,
    pub told: BTreeSet<String>,
    pub is_refused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub may_have_switched: BTreeSet<String>,
    pub still_runs: bool,
}

impl Running {
    fn may_have_switched(
        &self,
        top: &str,
        sight: &Sight,
        (by, now): (&Caller, Timestamp),
        switched_by_another: SwitchedByAnother<'_>,
    ) -> bool {
        let is_written_since = self
            .written_then
            .get(top)
            .is_some_and(|then| *then != sight.written);
        self.is_beside(by, now)
            && is_written_since
            && (self.may_switch.contains(top) || !switched_by_another(top, &sight.written))
    }

    fn is_beside(&self, by: &Caller, now: Timestamp) -> bool {
        let may_run_beside = match self.stands {
            Stands::InFront => self.of.subagent != by.subagent,
            Stands::FollowedByAnother => false,
            Stands::InTheBackground => true,
        };
        may_run_beside && now.duration_since(self.since) < MAY_STILL_RUN_FOR
    }
}

impl Tree {
    fn first_seen(place: Place) -> Tree {
        Tree {
            state: State::INITIAL.to_string(),
            left_on: place,
            switched_by_its_git: None,
        }
    }

    fn state(&self) -> State {
        self.state.parse().unwrap_or(State::INITIAL)
    }

    fn moves(&mut self, top: &str, change: Change) -> Option<Move> {
        let from = self.state();
        let to = from.on(change)?;
        self.state = to.to_string();
        Some(Move {
            work_tree: top.to_owned(),
            from,
            event: change,
            to,
        })
    }

    fn is_now_on(&mut self, top: &str, place: &Place, change: Change) -> Option<Move> {
        let is_settled = self.left_on.head == place.head && self.state() == State::Known;
        self.left_on = place.clone();
        if is_settled {
            return None;
        }
        self.moves(top, change)
    }

    fn is_found_on(&mut self, top: &str, place: &Place) -> Option<Move> {
        if self.left_on.head == place.head {
            self.is_now_on(top, place, Change::SwitchBack)
        } else {
            self.moves(top, Change::SwitchElsewhere)
        }
    }
}

impl Known {
    pub fn into_moves(self) -> Vec<Move> {
        self.moves
    }

    pub fn trees(&self) -> impl Iterator<Item = &str> {
        self.trees.keys().map(String::as_str)
    }

    pub fn switched_by_its_git(&self, top: &str, written: &str) -> bool {
        self.trees
            .get(top)
            .is_some_and(|tree| tree.switched_by_its_git.as_deref() == Some(written))
    }

    pub fn left_on_before_a_switch_elsewhere(
        &self,
        top: &str,
        sight: &Sight,
        at: (&Caller, Timestamp),
        switched_by_another: SwitchedByAnother<'_>,
    ) -> Option<&Place> {
        let left_on = &self.trees.get(top)?.left_on;
        let is_switched = sight.place.as_ref()?.head != left_on.head;
        let may_be_its_own = || {
            self.running
                .iter()
                .any(|running| running.may_have_switched(top, sight, at, switched_by_another))
        };
        (is_switched && !may_be_its_own()).then_some(left_on)
    }

    pub fn begins(
        &mut self,
        begun: Begun,
        sights: &Sights,
        now: Timestamp,
        switched_by_another: SwitchedByAnother<'_>,
    ) {
        let Begun {
            by,
            may_switch,
            told,
            is_refused,
        } = begun;
        self.running.retain(|running| {
            running.of != by && now.duration_since(running.since) < FORGOTTEN_AFTER
        });
        for running in &mut self.running {
            if running.stands == Stands::InFront && running.of.subagent == by.subagent {
                running.stands = Stands::FollowedByAnother;
            }
        }
        self.trees.retain(|top, _| sights.contains_key(top));
        for (top, sight) in sights {
            let Some(place) = &sight.place else {
                continue;
            };
            let is_elsewhere = self
                .left_on_before_a_switch_elsewhere(top, sight, (&by, now), switched_by_another)
                .is_some();
            let tree = self
                .trees
                .entry(top.clone())
                .or_insert_with(|| Tree::first_seen(place.clone()));
            if !is_elsewhere && tree.left_on.head != place.head {
                self.moves
                    .extend(tree.is_now_on(top, place, Change::SwitchItself));
                continue;
            }
            self.moves.extend(tree.is_found_on(top, place));
            if told.contains(top) {
                self.moves.extend(tree.is_now_on(top, place, Change::Tell));
            }
        }
        if is_refused {
            return;
        }
        self.running.push(Running {
            of: by,
            since: now,
            stands: Stands::InFront,
            may_switch,
            written_then: sights
                .iter()
                .map(|(top, sight)| (top.clone(), sight.written.clone()))
                .collect(),
        });
    }

    pub fn ends(
        &mut self,
        by: &Caller,
        sights: &Sights,
        ended: &Ended,
        switched_by_another: SwitchedByAnother<'_>,
    ) {
        let began = self
            .running
            .iter()
            .position(|running| running.of == *by && running.stands != Stands::InTheBackground);
        let written_then = match began {
            Some(nth) if ended.still_runs => {
                self.running[nth].stands = Stands::InTheBackground;
                self.running[nth].written_then.clone()
            }
            Some(nth) => self.running.remove(nth).written_then,
            None => BTreeMap::new(),
        };
        self.trees.retain(|top, _| sights.contains_key(top));
        for (top, sight) in sights {
            let may_have_switched = ended.may_have_switched.contains(top);
            let is_as_it_was = written_then.get(top) == Some(&sight.written);
            let Some(place) = &sight.place else {
                if !is_as_it_was {
                    self.trees.remove(top);
                }
                continue;
            };
            let tree = self
                .trees
                .entry(top.clone())
                .or_insert_with(|| Tree::first_seen(place.clone()));
            if is_as_it_was {
                if tree.left_on.head == place.head {
                    tree.left_on = place.clone();
                }
            } else if !may_have_switched && switched_by_another(top, &sight.written) {
                self.moves.extend(tree.is_found_on(top, place));
            } else {
                self.moves
                    .extend(tree.is_now_on(top, place, Change::SwitchItself));
                if may_have_switched {
                    tree.switched_by_its_git = Some(sight.written.clone());
                }
            }
        }
    }
}
