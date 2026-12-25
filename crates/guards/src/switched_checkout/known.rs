use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::known_branch::{Event as Change, State};
use serde::{Deserialize, Serialize};

use super::sight::{Place, Sight};

const MAY_STILL_RUN_FOR: SignedDuration = SignedDuration::from_hours(1);
const FORGOTTEN_AFTER: SignedDuration = SignedDuration::from_hours(24);

pub type Sights = BTreeMap<String, Sight>;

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
    in_the_background: bool,
    written_then: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caller {
    pub call: Option<String>,
    pub subagent: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ended {
    pub may_have_switched: bool,
    pub still_runs: bool,
}

impl Running {
    fn may_have_written(&self, top: &str, sight: &Sight, by: &Caller, now: Timestamp) -> bool {
        self.is_beside(by, now)
            && self
                .written_then
                .get(top)
                .is_some_and(|then| *then != sight.written)
    }

    fn is_beside(&self, by: &Caller, now: Timestamp) -> bool {
        (self.in_the_background || self.of.subagent != by.subagent)
            && now.duration_since(self.since) < MAY_STILL_RUN_FOR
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
        by: &Caller,
        now: Timestamp,
    ) -> Option<&Place> {
        let left_on = &self.trees.get(top)?.left_on;
        let is_switched = sight.place.as_ref()?.head != left_on.head;
        (is_switched && !self.may_be_its_own(top, sight, by, now)).then_some(left_on)
    }

    fn may_be_its_own(&self, top: &str, sight: &Sight, by: &Caller, now: Timestamp) -> bool {
        self.running
            .iter()
            .any(|running| running.may_have_written(top, sight, by, now))
    }

    pub fn begins(&mut self, by: Caller, sights: &Sights, told: &[String], now: Timestamp) {
        self.running.retain(|running| {
            running.of != by && now.duration_since(running.since) < FORGOTTEN_AFTER
        });
        self.trees.retain(|top, _| sights.contains_key(top));
        for (top, sight) in sights {
            let Some(place) = &sight.place else {
                continue;
            };
            let is_its_own = self.may_be_its_own(top, sight, &by, now);
            let tree = self
                .trees
                .entry(top.clone())
                .or_insert_with(|| Tree::first_seen(place.clone()));
            if is_its_own {
                self.moves
                    .extend(tree.is_now_on(top, place, Change::SwitchItself));
                continue;
            }
            self.moves.extend(tree.is_found_on(top, place));
            if told.contains(top) {
                self.moves.extend(tree.is_now_on(top, place, Change::Tell));
            }
        }
        self.running.push(Running {
            of: by,
            since: now,
            in_the_background: false,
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
        ended: Ended,
        switched_by_another: impl Fn(&str, &str) -> bool,
    ) {
        let began = self
            .running
            .iter()
            .position(|running| running.of == *by && !running.in_the_background);
        let written_then = match began {
            Some(nth) if ended.still_runs && ended.may_have_switched => {
                self.running[nth].in_the_background = true;
                self.running[nth].written_then.clone()
            }
            Some(nth) => self.running.remove(nth).written_then,
            None => BTreeMap::new(),
        };
        self.trees.retain(|top, _| sights.contains_key(top));
        for (top, sight) in sights {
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
            } else if !ended.may_have_switched && switched_by_another(top, &sight.written) {
                self.moves.extend(tree.is_found_on(top, place));
            } else {
                self.moves
                    .extend(tree.is_now_on(top, place, Change::SwitchItself));
                tree.switched_by_its_git = ended.may_have_switched.then(|| sight.written.clone());
            }
        }
    }
}
