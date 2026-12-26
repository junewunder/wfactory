use std::collections::{BTreeSet, HashSet};

use rusqlite::params;
use tracker::{LandingStep, UnitId};

use crate::landed_change::{Landings, Range, recorded_head};
use crate::recorded::{NotSure, Records, WhyNotSure};
use crate::undo::NotUndone;
use crate::workspace::WORKSPACE_STEP;

struct Below<'a> {
    commits: HashSet<String>,
    landings: &'a [LandingStep],
}

impl Landings<'_> {
    pub(crate) fn taken_in(
        &self,
        records: &Records,
        range: &Range,
        landings: &[LandingStep],
        not_sure: &[NotSure],
    ) -> Result<Vec<NotSure>, NotUndone> {
        let mut named: BTreeSet<UnitId> = not_sure
            .iter()
            .flat_map(|not_sure| not_sure.why.other_units())
            .collect();
        let below = Below {
            commits: self.all_of(&range.before)?,
            landings,
        };
        let touched = self.files(&range.before, &range.after)?;
        let mut found = Vec::new();
        for commit in records.others_known() {
            let by = records.recorded_by_others(&commit.id);
            if below.commits.contains(&commit.id) || by.is_subset(&named) {
                continue;
            }
            if self.brought_some_of(&commit.id, &by, range, &below, &touched)? {
                named.extend(&by);
                found.push(NotSure {
                    commit: commit.told.clone(),
                    why: WhyNotSure::MayHoldWorkOf(by),
                });
            }
        }
        let open = self.open_while_it_was_worked(records.unit(), landings)?;
        for commit in records.others_lost() {
            let mut by = records.recorded_by_others(commit);
            by.retain(|unit| open.contains(unit));
            if by.is_subset(&named) || self.landed_below(commit, &by, &below)? {
                continue;
            }
            named.extend(&by);
            found.push(NotSure {
                commit: commit.to_owned(),
                why: WhyNotSure::OpenWorkWasLost(by),
            });
        }
        Ok(found)
    }

    fn brought_some_of(
        &self,
        commit: &str,
        by: &BTreeSet<UnitId>,
        range: &Range,
        below: &Below<'_>,
        touched: &BTreeSet<String>,
    ) -> Result<bool, NotUndone> {
        if self.holds(commit, &range.after)? {
            return Ok(false);
        }
        let forks = self.forks_of(commit, &range.before)?;
        let Some(fork) = forks.first() else {
            return Ok(true);
        };
        let missing_below = self.missing_on(&range.before, commit)?;
        if missing_below.is_empty() || self.is_all_new_on(&range.after, commit)? {
            return Ok(false);
        }
        if self.is_all_new_on(&range.before, commit)? {
            return Ok(true);
        }
        let missing_after = self.missing_on(&range.after, commit)?;
        if self.landed_below(commit, by, below)? {
            return Ok(!missing_below.is_subset(&missing_after));
        }
        let its_own = self.files(fork, commit)?;
        let mut concerned = its_own.iter().chain(&missing_below).chain(&missing_after);
        Ok(concerned.any(|file| touched.contains(file)))
    }

    fn missing_on(&self, on: &str, commit: &str) -> Result<BTreeSet<String>, NotUndone> {
        let merge = self.merge(&self.fork_of(commit, on)?, on, commit)?;
        let mut missing = self.files(on, &merge.tree)?;
        missing.extend(merge.conflicts.into_iter().flatten());
        Ok(missing)
    }

    fn landed_below(
        &self,
        commit: &str,
        by: &BTreeSet<UnitId>,
        below: &Below<'_>,
    ) -> Result<bool, NotUndone> {
        for step in below.landings {
            if !by.contains(&step.unit) || !below.commits.contains(&step.commit) {
                continue;
            }
            let Some(head) = recorded_head(self.conn, step)? else {
                continue;
            };
            if head == commit
                || (self.has(&head)? && self.has(commit)? && self.holds(&head, commit)?)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn open_while_it_was_worked(
        &self,
        undone: UnitId,
        landings: &[LandingStep],
    ) -> Result<HashSet<UnitId>, NotUndone> {
        let its_landings = landings.iter().filter(|step| step.unit == undone);
        let last = its_landings.map(|step| step.effect).max();
        Ok(self
            .conn
            .prepare(
                "WITH worked AS (
                   SELECT coalesce((SELECT min(started_at) FROM effect
                                    WHERE effect.unit = undone.id AND kind = ?2),
                                   undone.created_at) AS since
                   FROM unit AS undone WHERE undone.id = ?1)
                 SELECT unit.id FROM unit, worked
                 WHERE unit.id != ?1
                   AND unit.created_at <= (SELECT started_at FROM effect WHERE id = ?3)
                   AND (
                   unit.state NOT IN ('done', 'dropped')
                   OR (SELECT max(at) FROM transition
                       WHERE machine = 'unit' AND subject = unit.id
                         AND to_state IN ('done', 'dropped')) >= worked.since)",
            )?
            .query_map(params![undone.0, WORKSPACE_STEP, last], |row| {
                Ok(UnitId(row.get(0)?))
            })?
            .collect::<Result<_, _>>()?)
    }
}
