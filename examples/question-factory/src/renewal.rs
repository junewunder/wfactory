use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use wf::anyhow;

use crate::drift::{Drift, due};
use crate::record::{Claim, Record};

pub fn problems(root: &Path, path: &str, record: &Record, at: &str) -> anyhow::Result<Vec<String>> {
    let mut drift = Drift::at(root, at)?;
    let landed = drift
        .record(path)?
        .map_err(|why| anyhow::anyhow!("cannot read the record to compare with, {why}"))?;
    let mut due_in = |record: &Record| -> BTreeMap<String, String> {
        due(drift.claims_read(record))
            .into_iter()
            .map(|due| (due.claim, due.why))
            .collect()
    };
    let (due, still_due) = (due_in(&landed), due_in(record));
    let mut problems = Vec::new();
    if (&record.question, &record.commit) != (&landed.question, &landed.commit) {
        problems.push(format!(
            "`question` or `commit` changed: keep them as they were, {:?} and {:?}, since the claims that still hold were read at that commit",
            landed.question, landed.commit
        ));
    }
    for claim in landed.claims() {
        if !record.claims().any(|kept| kept == claim) {
            problems.push(format!(
                "claim {:?} was changed or left out: keep it word for word, and write what holds now as a claim of its own",
                claim.name()
            ));
        }
    }
    for unknown in &landed.unknown {
        if !record.unknown.contains(unknown) {
            problems.push(format!(
                "unknown {:?} was changed or left out: keep it word for word",
                unknown.says
            ));
        }
    }
    let new_claims: Vec<Claim<'_>> = record
        .claims()
        .filter(|claim| !landed.claims().any(|old| old.name() == claim.name()))
        .collect();
    let new_unknowns = record
        .unknown
        .iter()
        .filter(|unknown| !landed.unknown.contains(unknown));
    for claim in &new_claims {
        if !matches!(claim, Claim::Inferred(_)) && claim.at() != Some(at) {
            problems.push(format!(
                "claim {:?} is new and does not say it was read at this commit: write `at = {at:?}`",
                claim.name()
            ));
        }
        if let Some(why) = still_due.get(claim.name()) {
            let instead = match claim {
                Claim::Inferred(_) => "Rest it on claims that hold now",
                Claim::Cited(_) => {
                    "Cite what replaced the claim it cites, if anything did, or write a claim with evidence of its own from this commit"
                }
                Claim::Observed(_) | Claim::Absent(_) => {
                    "Give it evidence of its own from this commit"
                }
            };
            problems.push(format!(
                "claim {:?} is new and already due, so it would be asked about again: {why}\n{instead}, or write an [[unknown]] that `replaces` the old claim when what holds now cannot be found out",
                claim.name()
            ));
        }
    }
    let replaced: BTreeSet<&str> = new_claims
        .iter()
        .map(|claim| claim.replaces())
        .chain(new_unknowns.map(|unknown| unknown.replaces.as_slice()))
        .flatten()
        .map(String::as_str)
        .collect();
    for name in &replaced {
        if !due.contains_key(*name) {
            problems.push(format!(
                "claim {name:?} is replaced, and it is not one whose evidence changed: leave it standing"
            ));
        }
    }
    for (name, why) in &due {
        if !replaced.contains(name.as_str()) {
            problems.push(format!(
                "nothing replaces claim {name:?}, which is due: {why}\nWrite what holds now as a claim with `replaces = [{name:?}]`, or as an [[unknown]] with it when that cannot be found out"
            ));
        }
    }
    Ok(problems)
}
