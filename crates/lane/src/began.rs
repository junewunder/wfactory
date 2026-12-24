use rusqlite::params;
use tracker::{LandingStep, UnitId};

use crate::landed_change::Landings;
use crate::recorded::{NotSure, Records, WhyNotSure};
use crate::undo::NotUndone;
use crate::workspace::WORKSPACE_STEP;

struct Began {
    unit: UnitId,
    on: String,
    branch_was_at: String,
}

impl Landings<'_> {
    pub(crate) fn begun_off_the_branch(
        &self,
        records: &Records,
        landed: &[LandingStep],
    ) -> Result<Vec<NotSure>, NotUndone> {
        let undone = records.unit();
        let mut held_by_it = None;
        let mut found = Vec::new();
        for began in self.begun_since_it_had_a_tree(undone)? {
            if self.held(&began.branch_was_at, &began.on)? {
                continue;
            }
            let why = if began.unit == undone {
                WhyNotSure::BeganOffTheBranch
            } else {
                let held = match &mut held_by_it {
                    Some(held) => held,
                    none => none.insert(self.held_by(records)?),
                };
                if !self.shares_work(&began, held, undone, landed)? {
                    continue;
                }
                WhyNotSure::AnotherUnitBeganOnIt(began.unit)
            };
            let commit = if self.has(&began.on)? {
                self.one(&began.on)?.map(|commit| commit.told)
            } else {
                None
            };
            found.push(NotSure {
                commit: commit.unwrap_or(began.on),
                why,
            });
        }
        Ok(found)
    }

    fn begun_since_it_had_a_tree(&self, undone: UnitId) -> Result<Vec<Began>, NotUndone> {
        Ok(self
            .conn
            .prepare(
                "SELECT unit.id, unit.starts_from, json_extract(tree.result, '$.base')
                 FROM unit JOIN effect AS tree ON tree.id = (
                   SELECT min(id) FROM effect
                   WHERE effect.unit = unit.id AND kind = ?2
                     AND json_extract(result, '$.base') IS NOT NULL)
                 WHERE starts_from IS NOT NULL AND unit.id NOT IN (SELECT unit FROM undoes)
                   AND (unit.id = ?1 OR unit.created_at >= (
                     SELECT min(started_at) FROM effect WHERE effect.unit = ?1 AND kind = ?2))
                 ORDER BY unit.id",
            )?
            .query_map(params![undone.0, WORKSPACE_STEP], |row| {
                Ok(Began {
                    unit: UnitId(row.get(0)?),
                    on: row.get(1)?,
                    branch_was_at: row.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    fn held_by(&self, records: &Records) -> Result<Vec<String>, NotUndone> {
        let mut held: Vec<String> = records.own_known().into_iter().map(str::to_owned).collect();
        let trees: Vec<String> = self
            .conn
            .prepare(
                "SELECT DISTINCT json_extract(result, '$.head') AS head FROM effect
                 WHERE unit = ?1 AND kind = ?2 AND head IS NOT NULL",
            )?
            .query_map(params![records.unit().0, WORKSPACE_STEP], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for head in trees {
            if !held.contains(&head) && self.has(&head)? {
                held.push(head);
            }
        }
        Ok(held)
    }

    fn shares_work(
        &self,
        began: &Began,
        held: &[String],
        undone: UnitId,
        landed: &[LandingStep],
    ) -> Result<bool, NotUndone> {
        if !self.has(&began.on)? {
            return Ok(false);
        }
        for commit in held {
            for shared in self.forks_of(&began.on, commit)? {
                if self.held(&began.branch_was_at, &shared)? {
                    continue;
                }
                let above = self.on_the_way(&shared, commit)?;
                let mut others = landed.iter().filter(|step| step.unit != undone);
                if !others.any(|step| above.contains(&step.commit)) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn held(&self, by: &str, commit: &str) -> Result<bool, NotUndone> {
        Ok(self.has(by)? && self.has(commit)? && self.holds(by, commit)?)
    }
}
