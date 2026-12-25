use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use store::Store;
use tracker::{LANDER_SEAT, LabelFilter, Run, STACK_LANDER_SEAT, Tracker, UnitId};

use crate::Error;
use crate::keeper::{Member, unit_scopes_to_land};
use crate::scope::Scopes;

pub(crate) type HeldByLanes = BTreeMap<u32, Vec<(UnitId, u32)>>;

pub(crate) fn held_by_lanes(store: &mut Store) -> Result<HeldByLanes, Error> {
    let mut held = HeldByLanes::new();
    for unit in Tracker::new(store).held()? {
        if let Some(lane) = unit.holder.as_deref().and_then(tracker::lane_of_holder) {
            held.entry(lane).or_default().push((unit.id, unit.attempt));
        }
    }
    Ok(held)
}

pub(crate) struct WantedMembers<'a> {
    pub run: &'a Run,
    pub held: &'a HeldByLanes,
    pub lanes_alive: &'a BTreeSet<u32>,
    pub past_grace: bool,
    pub now: Timestamp,
}

impl WantedMembers<'_> {
    fn is_down(&self, seat: u32) -> bool {
        self.run.left_down.contains_key(&seat)
    }

    pub fn lanes(&self, store: &mut Store) -> Result<BTreeSet<u32>, Error> {
        let mut lanes: BTreeSet<u32> = self
            .run
            .wanted_lanes()
            .filter(|lane| self.run.stops_claiming(*lane, self.now).is_none())
            .collect();
        lanes.extend(self.held.keys());
        if self.run.past_until(self.now) && !self.past_grace {
            lanes.extend(self.lanes_to_finish_waits(store)?);
        }
        lanes.retain(|lane| !self.is_down(*lane));
        Ok(lanes)
    }

    fn lanes_to_finish_waits(&self, store: &mut Store) -> Result<Vec<u32>, Error> {
        let (for_a_goal, by_number): (Vec<u32>, Vec<u32>) = self
            .run
            .wanted_lanes()
            .partition(|lane| tracker::is_goal_seat(*lane));
        let mut alike = vec![(self.run.labels(), by_number)];
        alike.extend(
            for_a_goal
                .into_iter()
                .map(|lane| (self.run.labels_of(lane), vec![lane])),
        );
        let mut finishers = Vec::new();
        for (labels, lanes) in alike {
            finishers.extend(self.alike_to_finish_waits(store, labels, lanes)?);
        }
        Ok(finishers)
    }

    fn alike_to_finish_waits(
        &self,
        store: &mut Store,
        labels: LabelFilter,
        lanes: Vec<u32>,
    ) -> Result<BTreeSet<u32>, Error> {
        let tracker = Tracker::new(store).with_labels(labels);
        if !tracker.any_waiting_to_finish(self.run, self.now)? {
            return Ok(BTreeSet::new());
        }
        let free: Vec<u32> = lanes
            .into_iter()
            .filter(|lane| !self.held.contains_key(lane))
            .collect();
        let mut finishers: BTreeSet<u32> = free
            .iter()
            .copied()
            .filter(|lane| self.run.asked_to_restart(*lane).is_some())
            .collect();
        if finishers.is_empty() && !free.iter().any(|lane| self.lanes_alive.contains(lane)) {
            finishers.extend(free.into_iter().find(|lane| !self.is_down(*lane)));
        }
        Ok(finishers)
    }

    pub fn lander(&self, store: &Store) -> Result<bool, Error> {
        Ok(!self.is_down(LANDER_SEAT)
            && !self.past_grace
            && (!self.run.past_until(self.now)
                || !self.lanes_alive.is_empty()
                || !crate::nothing_to_land(store)?))
    }

    pub fn a_stack_lander_has_time(&self) -> bool {
        !self.past_grace && (!self.run.past_until(self.now) || !self.lanes_alive.is_empty())
    }

    pub fn stack_lander(&self) -> bool {
        self.run.stack_lander && self.a_stack_lander_has_time() && !self.is_down(STACK_LANDER_SEAT)
    }

    pub fn scope_landers(
        &self,
        store: &mut Store,
        scopes: Option<&Scopes>,
    ) -> Result<BTreeSet<Member>, Error> {
        let mut landers = BTreeSet::new();
        if self.past_grace {
            return Ok(landers);
        }
        for scope in unit_scopes_to_land(store, scopes)? {
            let lander = Member::of_scope(store, &scope)?;
            if !self.is_down(lander.seat()) {
                landers.insert(lander);
            }
        }
        Ok(landers)
    }
}
