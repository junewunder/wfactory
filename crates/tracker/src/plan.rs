use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;

use jiff::Timestamp;
use rusqlite::Connection;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::added::{insert_unit, log_added, log_ensured, open_under_key, refuse_unfit};
use crate::branches::NamedBy;
use crate::needs::{insert_need, needs_of};
use crate::parked_issues::give_what_its_issue_kept;
use crate::questions::question_id;
use crate::{Error, NewUnit, On, Tracker, Unit, UnitId, load};

pub const DEFAULT_KIND: &str = "unit";
pub const PLAN_NAME_RULE: &str = "an entry's name has no spaces and no colon and is not a number, so that a need on it reads as nothing else";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanEntry {
    #[serde(skip)]
    pub line: usize,
    #[serde(default)]
    pub name: Option<String>,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub needs: Vec<PlanNeed>,
    #[serde(default, rename = "start")]
    pub starts_from: Option<String>,
    #[serde(default)]
    pub payload: Option<Value>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub priority: i64,
}

fn default_kind() -> String {
    DEFAULT_KIND.to_owned()
}

impl PlanEntry {
    fn as_new<'a>(&'a self, needs: &'a [On]) -> NewUnit<'a> {
        NewUnit {
            title: &self.title,
            body: &self.body,
            kind: &self.kind,
            needs,
            starts_from: self.starts_from.as_deref(),
            payload: self.payload.as_ref(),
            labels: &self.labels,
            priority: self.priority,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanNeed {
    Entry(String),
    Thing(On),
}

impl Display for PlanNeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlanNeed::Entry(name) => write!(f, "{name}"),
            PlanNeed::Thing(on) => write!(f, "{on}"),
        }
    }
}

fn reads_as_a_thing(text: &str) -> bool {
    text.contains(':') || text.parse::<i64>().is_ok()
}

fn is_entry_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(char::is_whitespace) && !reads_as_a_thing(name)
}

impl<'de> Deserialize<'de> for PlanNeed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<PlanNeed, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match (&value, value.as_i64()) {
            (Value::String(text), _)
                if crate::is_spelled_as_no_unit(text) || text.parse::<i64>().is_ok() =>
            {
                text.parse().map(PlanNeed::Thing).map_err(D::Error::custom)
            }
            (Value::String(name), _) => Ok(PlanNeed::Entry(name.clone())),
            (_, Some(id)) => Ok(PlanNeed::Thing(On::Unit(UnitId(id)))),
            _ => Err(D::Error::custom(format!(
                "a need is another entry's name, a unit id, or a question, probe or time as --needs takes it, not {value}"
            ))),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlanFault {
    #[error(transparent)]
    Refused(Error),
    #[error("{0:?} is not a name for an entry: {PLAN_NAME_RULE}")]
    BadName(String),
    #[error("the name {name} is already the entry's on line {first}: give each entry its own")]
    NameTwice { name: String, first: usize },
    #[error(
        "the key {key} is already the entry's on line {first}: a key is one unit's, so give this entry another or leave it out"
    )]
    KeyTwice { key: String, first: usize },
    #[error(
        "it needs {name:?}, which is no entry's name in this file ({names}) and no unit id, question, probe or time"
    )]
    NoSuchName { name: String, names: String },
    #[error("it needs {0} twice: name it once")]
    NeedTwice(PlanNeed),
    #[error(
        "it needs {0}, and no unit can need a job: a job is waited on mid-run by the unit that started it, with cx.wait_on"
    )]
    NeedsJob(On),
    #[error("the needs close a circle, so none of these could ever start: {0}")]
    Circle(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedNeed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on: Option<On>,
}

impl Display for PlannedNeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.name, &self.on) {
            (Some(name), Some(on)) => write!(f, "{name} ({on})"),
            (Some(name), None) => write!(f, "{name}"),
            (None, Some(on)) => write!(f, "{on}"),
            (None, None) => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedUnit {
    pub line: usize,
    pub name: Option<String>,
    pub id: Option<UnitId>,
    pub added: bool,
    pub title: String,
    pub kind: String,
    pub key: Option<String>,
    pub labels: Vec<String>,
    pub priority: i64,
    pub starts_from: Option<String>,
    pub needs: Vec<PlannedNeed>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lacks: Vec<PlannedNeed>,
}

impl PlannedUnit {
    fn of(entry: &PlanEntry, unit: Unit, added: bool) -> PlannedUnit {
        PlannedUnit {
            line: entry.line,
            name: entry.name.clone(),
            id: Some(unit.id),
            added,
            title: unit.title,
            kind: unit.kind,
            key: unit.key,
            labels: unit.labels,
            priority: unit.priority,
            starts_from: unit.starts_from,
            needs: Vec::new(),
            lacks: Vec::new(),
        }
    }
}

struct Written {
    unit: PlannedUnit,
    entry: usize,
    on: Vec<On>,
}

impl Tracker<'_> {
    pub fn add_plan(
        &mut self,
        plan: &[PlanEntry],
        now: Timestamp,
    ) -> Result<Vec<PlannedUnit>, Error> {
        let order = working_order(plan)?;
        let mut change = self.begin()?;
        let mut written = write_plan(change.sql(), plan, &order, now)?;
        for Written { unit, entry, .. } in &mut written {
            if let (true, Some(id), Some(key)) = (unit.added, unit.id, &plan[*entry].key)
                && let Some(given) = give_what_its_issue_kept(&mut change, key, id, now)?
            {
                unit.priority = given;
            }
        }
        let mut existing = BTreeMap::new();
        for one in &written {
            if let (false, Some(id)) = (one.unit.added, one.unit.id) {
                existing.insert(id, load(change.sql(), id)?);
            }
        }
        change.commit()?;
        for Written { unit, entry, on } in &written {
            let (entry, Some(id)) = (&plan[*entry], unit.id) else {
                continue;
            };
            match (existing.get(&id), entry.key.as_deref()) {
                (Some(open), Some(key)) => log_ensured(open, key),
                _ => log_added(id, &entry.as_new(on), entry.key.as_deref()),
            }
        }
        Ok(written.into_iter().map(|one| one.unit).collect())
    }

    pub fn preview_plan(
        &mut self,
        plan: &[PlanEntry],
        now: Timestamp,
    ) -> Result<Vec<PlannedUnit>, Error> {
        let order = working_order(plan)?;
        let change = self.begin()?;
        let written = write_plan(change.sql(), plan, &order, now)?;
        drop(change);
        let taken_back: BTreeSet<UnitId> = written
            .iter()
            .filter(|one| one.unit.added)
            .filter_map(|one| one.unit.id)
            .collect();
        let forget = |need: &mut PlannedNeed| {
            need.on
                .take_if(|on| matches!(on, On::Unit(id) if taken_back.contains(id)));
        };
        Ok(written
            .into_iter()
            .map(|Written { mut unit, .. }| {
                unit.id.take_if(|id| taken_back.contains(id));
                unit.added = false;
                unit.needs.iter_mut().for_each(forget);
                unit.lacks.iter_mut().for_each(forget);
                unit
            })
            .collect())
    }
}

fn at_line(entry: &PlanEntry, fault: PlanFault) -> Error {
    match fault {
        PlanFault::Refused(error @ (Error::Sqlite(_) | Error::Store(_))) => error,
        fault => Error::InPlan {
            line: entry.line,
            fault: Box::new(fault),
        },
    }
}

fn write_plan(
    conn: &Connection,
    plan: &[PlanEntry],
    order: &[usize],
    now: Timestamp,
) -> Result<Vec<Written>, Error> {
    for entry in plan {
        refuse_absent_needs(conn, entry).map_err(|fault| at_line(entry, fault))?;
    }
    let mut ids: BTreeMap<&str, UnitId> = BTreeMap::new();
    let mut written = Vec::new();
    for &at in order {
        let entry = &plan[at];
        let needs: Vec<PlannedNeed> = entry
            .needs
            .iter()
            .map(|need| match need {
                PlanNeed::Entry(name) => PlannedNeed {
                    name: Some(name.clone()),
                    on: ids.get(name.as_str()).copied().map(On::Unit),
                },
                PlanNeed::Thing(on) => PlannedNeed {
                    name: None,
                    on: Some(on.clone()),
                },
            })
            .collect();
        let on: Vec<On> = needs.iter().filter_map(|need| need.on.clone()).collect();
        let mut unit = write_entry(conn, entry, &on, now)
            .map_err(|error| at_line(entry, PlanFault::Refused(error)))?;
        if let (false, Some(id)) = (unit.added, unit.id) {
            let has = needs_of(conn, id, now)?;
            unit.lacks = needs
                .iter()
                .filter(|need| {
                    !has.iter()
                        .any(|held| need.on.as_ref().is_some_and(|on| held.on.is_on(on)))
                })
                .cloned()
                .collect();
        }
        unit.needs = needs;
        if let (Some(name), Some(id)) = (&entry.name, unit.id) {
            ids.insert(name, id);
        }
        written.push(Written {
            unit,
            entry: at,
            on,
        });
    }
    refuse_lacks_no_need_could_add(conn, plan, &written)?;
    Ok(written)
}

fn refuse_absent_needs(conn: &Connection, entry: &PlanEntry) -> Result<(), PlanFault> {
    for need in &entry.needs {
        let PlanNeed::Thing(on) = need else {
            continue;
        };
        match on {
            On::Unit(id) => {
                load(conn, *id).map_err(PlanFault::Refused)?;
            }
            On::Question(question) => {
                question_id(conn, question)
                    .and_then(|found| found.ok_or_else(|| Error::NoSuchQuestion(question.clone())))
                    .map_err(PlanFault::Refused)?;
            }
            On::Job(_) => return Err(PlanFault::NeedsJob(on.clone())),
            On::Probe { .. } | On::Time(_) => {}
        }
    }
    Ok(())
}

fn refuse_lacks_no_need_could_add(
    conn: &Connection,
    plan: &[PlanEntry],
    written: &[Written],
) -> Result<(), Error> {
    conn.execute_batch("SAVEPOINT lacks")?;
    for Written { unit, entry, .. } in written {
        for lack in &unit.lacks {
            if let (Some(id), Some(on)) = (unit.id, &lack.on) {
                insert_need(conn, id, on)
                    .map_err(|error| at_line(&plan[*entry], PlanFault::Refused(error)))?;
            }
        }
    }
    conn.execute_batch("ROLLBACK TO lacks; RELEASE lacks")?;
    Ok(())
}

fn write_entry(
    conn: &Connection,
    entry: &PlanEntry,
    needs: &[On],
    now: Timestamp,
) -> Result<PlannedUnit, Error> {
    let key = entry.key.as_deref();
    let new = entry.as_new(needs);
    refuse_unfit(&new, key)?;
    if let Some(key) = key
        && let Some(id) = open_under_key(conn, key)?
    {
        return Ok(PlannedUnit::of(entry, load(conn, id)?, false));
    }
    let id = insert_unit(conn, &new, key, NamedBy::Store, now)?;
    Ok(PlannedUnit::of(entry, load(conn, id)?, true))
}

fn working_order(plan: &[PlanEntry]) -> Result<Vec<usize>, Error> {
    let needs = needs_within(plan)?;
    let mut left: Vec<usize> = (0..plan.len()).collect();
    left.sort_by_key(|at| Reverse(plan[*at].priority));
    let mut placed = vec![false; plan.len()];
    let mut order = Vec::with_capacity(plan.len());
    while let Some(&first) = left.first() {
        let Some(next) = left
            .iter()
            .position(|at| needs[*at].iter().all(|on| placed[*on]))
        else {
            return Err(circle_from(first, plan, &needs, &placed));
        };
        let at = left.remove(next);
        placed[at] = true;
        order.push(at);
    }
    Ok(order)
}

fn needs_within(plan: &[PlanEntry]) -> Result<Vec<Vec<usize>>, Error> {
    let mut names: BTreeMap<&str, usize> = BTreeMap::new();
    let mut keys: BTreeMap<&str, usize> = BTreeMap::new();
    for (at, entry) in plan.iter().enumerate() {
        if let Some(name) = entry.name.as_deref() {
            if !is_entry_name(name) {
                return Err(at_line(entry, PlanFault::BadName(name.to_owned())));
            }
            if let Some(first) = names.insert(name, at) {
                let fault = PlanFault::NameTwice {
                    name: name.to_owned(),
                    first: plan[first].line,
                };
                return Err(at_line(entry, fault));
            }
        }
        if let Some(key) = entry.key.as_deref()
            && let Some(first) = keys.insert(key, at)
        {
            let fault = PlanFault::KeyTwice {
                key: key.to_owned(),
                first: plan[first].line,
            };
            return Err(at_line(entry, fault));
        }
    }
    plan.iter()
        .map(|entry| entries_needed(entry, &names).map_err(|fault| at_line(entry, fault)))
        .collect()
}

fn entries_needed(
    entry: &PlanEntry,
    names: &BTreeMap<&str, usize>,
) -> Result<Vec<usize>, PlanFault> {
    let mut needed = Vec::new();
    for (nth, need) in entry.needs.iter().enumerate() {
        if entry.needs[..nth].contains(need) {
            return Err(PlanFault::NeedTwice(need.clone()));
        }
        let PlanNeed::Entry(name) = need else {
            continue;
        };
        let Some(at) = names.get(name.as_str()) else {
            return Err(PlanFault::NoSuchName {
                name: name.clone(),
                names: if names.is_empty() {
                    String::from("no entry has one")
                } else {
                    names.keys().copied().collect::<Vec<_>>().join(", ")
                },
            });
        };
        needed.push(*at);
    }
    Ok(needed)
}

fn circle_from(first: usize, plan: &[PlanEntry], needs: &[Vec<usize>], placed: &[bool]) -> Error {
    let mut path = vec![first];
    let mut at = first;
    while let Some(&next) = needs[at].iter().find(|on| !placed[**on]) {
        if let Some(start) = path.iter().position(|seen| *seen == next) {
            path.drain(..start);
            break;
        }
        path.push(next);
        at = next;
    }
    let called = |at: usize| {
        let entry = &plan[at];
        let name = entry.name.as_deref().unwrap_or(&entry.title);
        format!("{name} (line {})", entry.line)
    };
    let circle: Vec<String> = path
        .iter()
        .chain(path.first())
        .map(|at| called(*at))
        .collect();
    at_line(&plan[path[0]], PlanFault::Circle(circle.join(" needs ")))
}
