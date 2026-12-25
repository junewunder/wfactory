use std::collections::BTreeSet;

use tracker::QueuedDrop;

use super::imported_waits_on;
use crate::{Hand, IssueQueue, Issues, Unit, UnitId, UnitState};

impl Hand<'_> {
    pub(super) fn drop_closed(
        &mut self,
        queue: IssueQueue,
        issues: &Issues,
        listed: &BTreeSet<u64>,
    ) -> anyhow::Result<()> {
        let unlisted = |unit: Unit| -> Option<(u64, UnitId)> {
            let at = lane::issue_of_key(unit.key.as_deref()?)?;
            (unit.kind == queue.kind && at.repo == issues.repo() && !listed.contains(&at.number))
                .then_some((at.number, unit.id))
        };
        let queued: Vec<(u64, UnitId)> = self
            .tracker()
            .list_labelled(Some(UnitState::Queued), &[queue.label.into()])?
            .into_iter()
            .filter_map(unlisted)
            .collect();
        let numbers: BTreeSet<u64> = queued.iter().map(|(number, _)| *number).collect();
        let numbers: Vec<u64> = numbers.into_iter().collect();
        let closed = issues.closed_among(&numbers)?;
        if closed.is_empty() {
            return Ok(());
        }
        let now = self.now();
        let mut tracker = self.tracker();
        let units = tracker.list(None)?;
        let mut left: Vec<(UnitId, String)> = queued
            .into_iter()
            .filter_map(|(number, unit)| {
                let found = closed.iter().find(|found| found.number == number)?;
                let note = format!("GitHub says {}#{number} is {found}", issues.repo());
                Some((unit, note))
            })
            .collect();
        loop {
            let mut kept = Vec::new();
            let before = left.len();
            for (unit, note) in left {
                let may_break = imported_waits_on(&units, unit);
                if let QueuedDrop::NeededBy(_) =
                    tracker.drop_queued_by_factory(unit, &may_break, &note, now)?
                {
                    kept.push((unit, note));
                }
            }
            if kept.is_empty() || kept.len() == before {
                return Ok(());
            }
            left = kept;
        }
    }
}

#[cfg(test)]
mod tests;
