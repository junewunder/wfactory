use std::collections::BTreeMap;

use jiff::Timestamp;
use rusqlite::{Connection, named_params};
use serde_json::json;

use crate::lander_takes::{LanderTakes, NOT_ON_A_BROKEN_BASE, TAKES, TakesParams};
use crate::needs::CLAIMABLE;
use crate::{Error, FITS, OF_KINDS, OF_UNITS, QUEUE_ORDER, TAKEN, Tracker, UnitId, label_params};

pub(crate) const NOT_HELD_BY_LEVEL: &str =
    "unit.id NOT IN (SELECT value FROM json_each(:held_by_level))";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeldByLevel {
    pub every_other: Option<String>,
    pub kinds: BTreeMap<String, Option<String>>,
    pub units: BTreeMap<UnitId, Option<String>>,
    pub until: Option<Timestamp>,
    pub paused_at_any_level: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassedOverForLevel {
    pub unit: UnitId,
    pub why: String,
}

impl HeldByLevel {
    pub fn why(&self, unit: Option<UnitId>, kind: &str) -> Option<&str> {
        self.at_its_own_level(unit, kind)
            .unwrap_or(&self.every_other)
            .as_deref()
    }

    fn at_its_own_level(&self, unit: Option<UnitId>, kind: &str) -> Option<&Option<String>> {
        unit.and_then(|unit| self.units.get(&unit))
            .or_else(|| self.kinds.get(kind))
    }

    pub fn held_until(&self, unit: UnitId, kind: &str) -> Option<Timestamp> {
        self.why(Some(unit), kind).and(self.until)
    }

    pub fn starts_past_a_pause(&self, unit: UnitId, kind: &str) -> bool {
        !self.paused_at_any_level && self.at_its_own_level(Some(unit), kind) == Some(&None)
    }

    pub fn any_has_its_own(&self) -> bool {
        !self.kinds.is_empty() || !self.units.is_empty()
    }

    pub fn lets_one_start_that_has_its_own(&self) -> bool {
        self.kinds
            .values()
            .chain(self.units.values())
            .any(Option::is_none)
    }

    pub(crate) fn candidates_held(
        &self,
        conn: &Connection,
        takes: &TakesParams,
        tip: Option<&str>,
    ) -> Result<Vec<PassedOverForLevel>, Error> {
        let mut values = takes.named().to_vec();
        values.push((":tip", &tip));
        let ready: Vec<(UnitId, String)> = conn
            .prepare_cached(&format!(
                "SELECT unit.id, unit.kind FROM unit JOIN candidate ON candidate.id = unit.candidate
                 WHERE unit.state = 'ready_to_land' AND {TAKES} AND {NOT_ON_A_BROKEN_BASE} ORDER BY candidate.id"
            ))?
            .query_map(values.as_slice(), |row| {
                Ok((UnitId(row.get(0)?), row.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        Ok(self.passed_over(ready))
    }

    fn passed_over(&self, units: Vec<(UnitId, String)>) -> Vec<PassedOverForLevel> {
        units
            .into_iter()
            .filter_map(|(unit, kind)| {
                let why = self.why(Some(unit), &kind)?.to_owned();
                Some(PassedOverForLevel { unit, why })
            })
            .collect()
    }

    pub(crate) fn units_held(&self, conn: &Connection) -> Result<String, Error> {
        if *self == HeldByLevel::default() {
            return Ok(String::from("[]"));
        }
        let rows: Vec<(UnitId, String)> = conn
            .prepare_cached("SELECT id, kind FROM unit WHERE state IN ('queued', 'ready_to_land')")?
            .query_map([], |row| Ok((UnitId(row.get(0)?), row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let held: Vec<UnitId> = self
            .passed_over(rows)
            .into_iter()
            .map(|passed| passed.unit)
            .collect();
        Ok(json!(held).to_string())
    }
}

impl<'store> Tracker<'store> {
    pub fn with_held_by_level(mut self, held: &HeldByLevel) -> Tracker<'store> {
        self.held_by_level = held.clone();
        self
    }

    pub fn passed_over_for_level(&self, now: Timestamp) -> Result<Vec<PassedOverForLevel>, Error> {
        if self.held_by_level == HeldByLevel::default() {
            return Ok(Vec::new());
        }
        Ok(self
            .held_by_level
            .passed_over(self.claimable_at_any_level(now)?))
    }

    pub fn candidates_passed_over_for_level(
        &self,
        takes: &LanderTakes,
        tip: Option<&str>,
    ) -> Result<Vec<PassedOverForLevel>, Error> {
        if self.held_by_level == HeldByLevel::default() {
            return Ok(Vec::new());
        }
        self.held_by_level
            .candidates_held(self.store.sql()?, &takes.params(), tip)
    }

    pub fn has_a_unit_its_level_lets_start(&self, now: Timestamp) -> Result<bool, Error> {
        let claimable = self.claimable_at_any_level(now)?;
        Ok(claimable
            .iter()
            .any(|(unit, kind)| self.held_by_level.why(Some(*unit), kind).is_none()))
    }

    fn claimable_at_any_level(&self, now: Timestamp) -> Result<Vec<(UnitId, String)>, Error> {
        let (only, not) = label_params(&self.labels);
        let too_long = json!(self.too_long).to_string();
        let claimable = self
            .store
            .sql()?
            .prepare_cached(&format!(
                "SELECT id, kind FROM unit WHERE {CLAIMABLE} AND {TAKEN} AND {OF_KINDS} AND {OF_UNITS} AND {FITS} ORDER BY {QUEUE_ORDER}"
            ))?
            .query_map(
                named_params! {":only": only, ":not": not, ":too_long": too_long, ":now": now.as_millisecond(), ":kinds": self.only_kinds, ":units": self.only_units()},
                |row| Ok((UnitId(row.get(0)?), row.get(1)?)),
            )?
            .collect::<Result<_, _>>()?;
        Ok(claimable)
    }
}
