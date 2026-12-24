use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use wf::anyhow::{self, Context};
use wf::{Hand, NewUnit, SignedDuration, Unit, UnitId, UnitState, json};

use crate::drift::{Drift, DueClaim, Reads, due};
use crate::question::{KIND, Question};
use crate::record::{Record, record_name};
use crate::snapshot::Snapshot;

pub const FUNCTION: &str = "ask-again";
pub const EVERY: SignedDuration = SignedDuration::from_mins(10);
pub const TIP: &str = "origin/main";
const REMOTE: &str = "origin";

struct DueRecord {
    path: String,
    question: Question,
    cites_due: Vec<String>,
}

pub fn ask_again(hand: &mut Hand<'_>) -> Result<(), String> {
    file_due(hand).map_err(|error| format!("{error:#}"))
}

fn file_due(hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let root = hand.root()?.to_path_buf();
    let units: Vec<Unit> = hand
        .tracker()
        .list(None)?
        .into_iter()
        .filter(|unit| unit.kind == KIND)
        .collect();
    let mut open = open_by_record(&units);
    let tip = fetched_tip(&root)?;
    let mut drift = Drift::at(&root, &tip)?;
    let mut to_file = Vec::new();
    for path in drift.records()? {
        if open.contains_key(&path) {
            continue;
        }
        match drift.record(&path)? {
            Ok(record) => {
                let read = drift.claims_read(&record);
                for (claim, reads) in &read {
                    if let Reads::Unknown(why) = reads {
                        hand.say(&format!("{path}: claim {claim:?} reads unknown: {why}"))?;
                    }
                }
                let due = due(read);
                if !due.is_empty() {
                    to_file.push(due_record(path, &record, due));
                }
            }
            Err(why) => hand.say(&format!("every claim reads unknown in {why}"))?,
        }
    }
    to_file.retain(|record| !dropped_last(&units, record));
    while !to_file.is_empty() {
        let record = to_file.remove(next_to_file(&to_file));
        let id = file(hand, &record, &open)?;
        hand.say(&format!(
            "asked again about {} of {} in unit {id}",
            claims_named(&record.question.asks_again),
            record.path
        ))?;
        open.insert(record.path, id);
    }
    Ok(())
}

fn claims_named(due: &[DueClaim]) -> String {
    let named: Vec<String> = due.iter().map(|due| format!("{:?}", due.claim)).collect();
    named.join(", ")
}

fn open_by_record(units: &[Unit]) -> BTreeMap<String, UnitId> {
    units
        .iter()
        .filter(|unit| !matches!(unit.state, UnitState::Done | UnitState::Dropped))
        .filter_map(|unit| Some((unit.payload::<Question>().ok()?.path(), unit.id)))
        .collect()
}

fn dropped_last(units: &[Unit], record: &DueRecord) -> bool {
    units
        .iter()
        .filter_map(|unit| Some((unit, unit.payload::<Question>().ok()?)))
        .filter(|(_, question)| question.path() == record.path)
        .max_by_key(|(unit, _)| unit.id)
        .is_some_and(|(unit, question)| {
            unit.state == UnitState::Dropped && question.asks_again == record.question.asks_again
        })
}

fn fetched_tip(root: &Path) -> anyhow::Result<String> {
    let fetched = Command::new("git")
        .args(["fetch", "--quiet", REMOTE])
        .current_dir(root)
        .output()
        .context("cannot run git: install it")?;
    anyhow::ensure!(
        fetched.status.success(),
        "git fetch {REMOTE} ended with {}: {}",
        fetched.status,
        String::from_utf8_lossy(&fetched.stderr).trim()
    );
    Snapshot::commit_named(root, TIP)?
        .with_context(|| format!("{TIP} is no commit here, and answers land on it"))
}

fn due_record(path: String, record: &Record, due: Vec<DueClaim>) -> DueRecord {
    let cites_due = record
        .cited
        .iter()
        .filter(|cited| cited.record != path && due.iter().any(|due| due.claim == cited.name))
        .map(|cited| cited.record.clone())
        .collect();
    let name = record_name(&path).unwrap_or(&path).to_owned();
    let asks: Vec<&str> = record.question.split_whitespace().collect();
    DueRecord {
        path,
        question: Question {
            name,
            asks: asks.join(" "),
            splits_into: Vec::new(),
            asks_again: due,
            waits_for: Vec::new(),
        },
        cites_due,
    }
}

fn next_to_file(to_file: &[DueRecord]) -> usize {
    to_file
        .iter()
        .position(|record| {
            !to_file
                .iter()
                .any(|other| record.cites_due.contains(&other.path))
        })
        .unwrap_or(0)
}

fn file(
    hand: &mut Hand<'_>,
    record: &DueRecord,
    open: &BTreeMap<String, UnitId>,
) -> anyhow::Result<UnitId> {
    let DueRecord {
        path,
        question,
        cites_due,
    } = record;
    let mut waits_for: Vec<UnitId> = cites_due
        .iter()
        .filter_map(|cited| open.get(cited).copied())
        .collect();
    waits_for.sort();
    waits_for.dedup();
    let question = Question {
        waits_for,
        ..question.clone()
    };
    let changed: Vec<String> = question
        .asks_again
        .iter()
        .map(|due| format!("Claim {:?}: {}", due.claim, due.why))
        .collect();
    let now = hand.now();
    let filed = hand.tracker().ensure(
        &format!("{FUNCTION}/{path}"),
        &NewUnit {
            title: &format!("Ask again: {}", question.asks),
            body: &format!(
                "The evidence of these claims in {path} changed since they were made:\n\n{}",
                changed.join("\n\n")
            ),
            kind: KIND,
            payload: Some(&json!(question)),
            ..NewUnit::default()
        },
        now,
    )?;
    Ok(filed.id())
}
