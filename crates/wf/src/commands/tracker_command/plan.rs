use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Context;
use serde::Serialize;
use tracker::{On, PlanEntry, PlanNeed, PlannedNeed, PlannedUnit, UnitId};

use super::add::{Start, pin_start, resolve_start};
use super::needs::refuse_unregistered_probes;
use crate::commands::{Call, FactoryKnows};
use crate::output::Render;
use crate::unit_name::UnitName;

pub(super) fn add_plan(file: &Path, dry_run: bool, call: Call<'_>) -> anyhow::Result<()> {
    let (units, starts) = planned(file, dry_run, call)
        .with_context(|| format!("nothing of the plan {} was added", file.display()))?;
    let unpinned: Vec<String> = units
        .iter()
        .filter(|unit| unit.added)
        .filter_map(|unit| Some((starts.get(&unit.line)?, unit.id?)))
        .filter_map(|(start, id)| pin_start(start, id).err())
        .map(|error| format!("{error:#}"))
        .collect();
    call.out.show(&Plan::of(dry_run, units))?;
    anyhow::ensure!(
        unpinned.is_empty(),
        "the whole plan was added, so do not add it again: {}",
        unpinned.join("; ")
    );
    Ok(())
}

fn planned(
    file: &Path,
    dry_run: bool,
    call: Call<'_>,
) -> anyhow::Result<(Vec<PlannedUnit>, BTreeMap<usize, Start>)> {
    let text = std::fs::read_to_string(file).context("cannot read it")?;
    let mut starts = BTreeMap::new();
    let mut plan = Vec::new();
    for (line, text) in (1..).zip(text.lines()) {
        if text.trim().is_empty() {
            continue;
        }
        let (entry, start) =
            read_entry(line, text, call.factory).with_context(|| format!("line {line}"))?;
        starts.extend(start.map(|start| (line, start)));
        plan.push(entry);
    }
    anyhow::ensure!(
        !plan.is_empty(),
        "it holds no units: write one JSON object a line, such as {{\"title\":\"Write the API\"}}"
    );
    name_units(&mut plan, call)?;
    let units = call.tracker(|tracker| {
        if dry_run {
            tracker.preview_plan(&plan, call.now)
        } else {
            tracker.add_plan(&plan, call.now)
        }
    })?;
    Ok((units, starts))
}

fn name_units(plan: &mut [PlanEntry], call: Call<'_>) -> anyhow::Result<()> {
    let entries: BTreeSet<String> = plan.iter().filter_map(|entry| entry.name.clone()).collect();
    for entry in plan {
        let line = entry.line;
        for need in &mut entry.needs {
            let PlanNeed::Entry(text) = need else {
                continue;
            };
            if entries.contains(text) {
                continue;
            }
            let Ok(name) = text.parse::<UnitName>() else {
                continue;
            };
            match call.unit(&name) {
                Ok(id) => *need = PlanNeed::Thing(On::Unit(id)),
                Err(_) if name.is_any_key() => {}
                Err(refused) => return Err(refused.context(format!("line {line}"))),
            }
        }
    }
    Ok(())
}

fn read_entry(
    line: usize,
    text: &str,
    factory: &FactoryKnows<'_>,
) -> anyhow::Result<(PlanEntry, Option<Start>)> {
    let mut entry: PlanEntry = serde_json::from_str(text).map_err(|error| in_one_line(&error))?;
    entry.line = line;
    if let Some(kinds) = factory.kinds
        && !kinds.contains(&entry.kind)
    {
        anyhow::bail!(
            "this factory has no program for kind {:?}: {}",
            entry.kind,
            if kinds.is_empty() {
                String::from("it registers none")
            } else {
                format!("its kinds are {}", kinds.join(", "))
            }
        );
    }
    let things: Vec<On> = entry
        .needs
        .iter()
        .filter_map(|need| match need {
            PlanNeed::Thing(on) => Some(on.clone()),
            PlanNeed::Entry(_) => None,
        })
        .collect();
    refuse_unregistered_probes(&things, factory.probes)?;
    let start = entry
        .starts_from
        .as_deref()
        .map(|rev| resolve_start("start", rev))
        .transpose()?;
    entry.starts_from = start.as_ref().map(|start| start.commit.clone());
    Ok((entry, start))
}

fn in_one_line(error: &serde_json::Error) -> anyhow::Error {
    let said = error.to_string();
    let place = format!(" at line {} column {}", error.line(), error.column());
    match said.strip_suffix(&place) {
        Some(why) => anyhow::anyhow!("column {}: {why}", error.column()),
        None => anyhow::anyhow!(said),
    }
}

#[derive(Debug, Serialize)]
struct Plan {
    dry_run: bool,
    added: usize,
    ids: BTreeMap<String, UnitId>,
    units: Vec<PlannedUnit>,
}

impl Plan {
    fn of(dry_run: bool, units: Vec<PlannedUnit>) -> Plan {
        Plan {
            dry_run,
            added: units.iter().filter(|unit| unit.added).count(),
            ids: units
                .iter()
                .filter_map(|unit| Some((unit.name.clone()?, unit.id?)))
                .collect(),
            units,
        }
    }
}

impl Render for Plan {
    fn human(&self) -> String {
        let open = self
            .units
            .iter()
            .filter(|unit| !unit.added && unit.id.is_some())
            .count();
        let kept = match open {
            0 => String::new(),
            1 => String::from(". 1 entry stands for the unit still open under its key"),
            open => format!(". {open} entries stand for the units still open under their keys"),
        };
        let first = if self.dry_run {
            format!(
                "would add {}, in the order they could be worked{kept}:",
                units(self.units.len() - open)
            )
        } else {
            format!("added {}{kept}:", units(self.added))
        };
        std::iter::once(first)
            .chain(self.units.iter().map(unit_lines))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn units(count: usize) -> String {
    match count {
        0 => String::from("nothing"),
        1 => String::from("1 unit"),
        count => format!("{count} units"),
    }
}

fn unit_lines(unit: &PlannedUnit) -> String {
    let called = unit
        .name
        .clone()
        .unwrap_or_else(|| format!("line {}", unit.line));
    let id = unit.id.map(|id| format!("unit {id} ")).unwrap_or_default();
    let mut facts = vec![format!("kind {}", unit.kind)];
    facts.extend(unit.key.iter().map(|key| format!("key {key}")));
    if !unit.labels.is_empty() {
        facts.push(format!("labels {}", unit.labels.join(" ")));
    }
    if unit.priority != 0 {
        facts.push(format!("priority {}", unit.priority));
    }
    facts.extend(
        unit.starts_from
            .iter()
            .map(|commit| format!("starts from {commit}")),
    );
    if unit.id.is_some() && !unit.added {
        facts.push(String::from("already open, not added"));
    } else if !unit.needs.is_empty() {
        facts.push(format!("needs {}", listed(&unit.needs)));
    }
    let line = format!("{called}: {id}{:?}, {}", unit.title, facts.join(", "));
    if unit.lacks.is_empty() {
        line
    } else {
        format!(
            "{line}\n  it was left without needs this file gives it: {}. tracker need adds one",
            listed(&unit.lacks)
        )
    }
}

fn listed(needs: &[PlannedNeed]) -> String {
    needs
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}
