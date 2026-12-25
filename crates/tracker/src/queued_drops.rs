use std::collections::BTreeSet;

use jiff::Timestamp;
use machines::unit::{Event, State};

use crate::needs::needed_by;
use crate::{Error, FACTORY_ACTOR, Keeps, Tracker, Unit, UnitId, apply, load};

#[derive(Debug, Clone, PartialEq)]
pub enum QueuedDrop {
    Dropped(Box<Unit>),
    NeededBy(BTreeSet<UnitId>),
    NotQueued(State),
}

impl Tracker<'_> {
    pub fn drop_queued_by_factory(
        &mut self,
        id: UnitId,
        needs_that_may_break: &BTreeSet<UnitId>,
        note: &str,
        now: Timestamp,
    ) -> Result<QueuedDrop, Error> {
        let mut change = self.begin()?;
        let state = load(change.sql(), id)?.state;
        if state != State::Queued {
            return Ok(QueuedDrop::NotQueued(state));
        }
        let mut needed_by = needed_by(change.sql(), id)?;
        needed_by.retain(|unit| !needs_that_may_break.contains(unit));
        if !needed_by.is_empty() {
            return Ok(QueuedDrop::NeededBy(needed_by));
        }
        let unit = apply(
            &mut change,
            id,
            Event::Drop,
            FACTORY_ACTOR,
            note,
            now,
            Keeps::Nothing,
        )?;
        change.commit()?;
        Ok(QueuedDrop::Dropped(Box::new(unit)))
    }
}
