use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use wf::anyhow;

use crate::record::{Absent, Evidence, Inferred, Observed, Quote, Record, SearchResult};
use crate::snapshot::{Snapshot, stays_inside};

const LINES_SHOWN: usize = 20;

pub fn problems(root: &Path, record: &Record) -> anyhow::Result<Vec<String>> {
    let mut problems = wording(record);
    problems.extend(names(record));
    problems.extend(foundations(record));
    let Some(snapshot) = Snapshot::at(root, &record.commit)? else {
        problems.push(format!(
            "`commit` is {:?}, which is no commit in this repository: give a commit's whole id, since a branch or a short id can come to mean another commit, and fetch it if only the remote has it",
            record.commit
        ));
        return Ok(problems);
    };
    for claim in &record.observed {
        let problem = observed(&snapshot, claim)?;
        problems.extend(problem.map(|problem| about(&claim.name, &problem)));
    }
    for claim in &record.absent {
        let problem = absent(&snapshot, claim)?;
        problems.extend(problem.map(|problem| about(&claim.name, &problem)));
    }
    Ok(problems)
}

fn about(claim: &str, problem: &str) -> String {
    format!("claim {claim:?} {problem}")
}

fn wording(record: &Record) -> Vec<String> {
    let mut problems = Vec::new();
    if record.question.trim().is_empty() {
        problems.push(String::from("`question` is empty: write what was asked"));
    }
    if record.claims().next().is_none() && record.unknown.is_empty() {
        problems.push(String::from(
            "the record holds no claim and no unknown: when nothing was found out, say so in an [[unknown]] with what would settle it",
        ));
    }
    for (name, says) in record.claims() {
        if says.trim().is_empty() {
            problems.push(about(name, "has an empty `says`: write what it claims"));
        }
    }
    for unknown in &record.unknown {
        if unknown.says.trim().is_empty() {
            problems.push(String::from(
                "an unknown has an empty `says`: write what is not known",
            ));
        } else if unknown.settled_by.trim().is_empty() {
            problems.push(format!(
                "unknown {:?} has an empty `settled_by`: write what would settle it",
                unknown.says
            ));
        }
    }
    problems
}

fn names(record: &Record) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut problems = Vec::new();
    for (name, says) in record.claims() {
        if name.trim().is_empty() {
            problems.push(format!(
                "the claim that says {says:?} has an empty `name`: name it, so another claim can rest on it"
            ));
        } else if !seen.insert(name) {
            problems.push(about(
                name,
                "shares its name with another: give each claim its own",
            ));
        }
    }
    problems
}

fn foundations(record: &Record) -> Vec<String> {
    let known: BTreeSet<&str> = record.claims().map(|(name, _)| name).collect();
    let rests_on: BTreeMap<&str, &[String]> = record
        .inferred
        .iter()
        .map(|claim| (claim.name.as_str(), claim.rests_on.as_slice()))
        .collect();
    let mut problems = Vec::new();
    for claim in &record.inferred {
        if claim.rests_on.is_empty() {
            problems.push(about(
                &claim.name,
                "is inferred and rests on nothing: name the claims it follows from in `rests_on`, or make it an [[unknown]]",
            ));
        }
        for name in &claim.rests_on {
            if !known.contains(name.as_str()) {
                problems.push(about(
                    &claim.name,
                    &format!("rests on {name:?}, and no claim has that name"),
                ));
            }
        }
        if rests_on_itself(claim, &rests_on) {
            problems.push(about(
                &claim.name,
                &format!(
                    "rests on itself through {}: rest it on claims that do not follow from it",
                    claim.rests_on.join(", ")
                ),
            ));
        }
    }
    problems
}

fn rests_on_itself(claim: &Inferred, rests_on: &BTreeMap<&str, &[String]>) -> bool {
    let mut reached = BTreeSet::new();
    let mut next: Vec<&str> = claim.rests_on.iter().map(String::as_str).collect();
    while let Some(name) = next.pop() {
        if reached.insert(name) {
            next.extend(
                rests_on
                    .get(name)
                    .into_iter()
                    .flat_map(|names| names.iter())
                    .map(String::as_str),
            );
        }
    }
    reached.contains(claim.name.as_str())
}

fn observed(snapshot: &Snapshot<'_>, claim: &Observed) -> anyhow::Result<Option<String>> {
    match &claim.evidence {
        None => Ok(Some(String::from(
            "is observed and cites nothing: give it an [observed.evidence.quote] or an [observed.evidence.result]",
        ))),
        Some(Evidence::Quote(quote)) => quoted(snapshot, quote),
        Some(Evidence::Result(result)) => found(snapshot, result),
    }
}

fn quoted(snapshot: &Snapshot<'_>, quote: &Quote) -> anyhow::Result<Option<String>> {
    let lines: Vec<&str> = quote.lines.lines().collect();
    if quote.lines.trim().is_empty() {
        return Ok(Some(format!("quotes no text from {}", quote.path)));
    }
    let file = if stays_inside(&quote.path) {
        snapshot.file(&quote.path)?
    } else {
        None
    };
    let Some(file) = file else {
        return Ok(Some(format!(
            "quotes {:?}, which is no file at the commit: give its path from the repository's root",
            quote.path
        )));
    };
    let held: Vec<&str> = file.lines().collect();
    let holds = held.windows(lines.len()).any(|window| window == lines);
    Ok((!holds).then(|| {
        format!(
            "quotes lines that {} does not hold at the commit: copy whole lines that follow each other, with their indentation. It quotes:\n{}",
            quote.path,
            shown(&lines)
        )
    }))
}

fn found(snapshot: &Snapshot<'_>, result: &SearchResult) -> anyhow::Result<Option<String>> {
    if let Some(refusal) = result.search.refusal(snapshot)? {
        return Ok(Some(refusal));
    }
    let recorded: Vec<&str> = result.finds.lines().collect();
    if result.finds.trim().is_empty() {
        return Ok(Some(String::from(
            "is observed and its search finds nothing: write it as an [[absent]] claim with that search",
        )));
    }
    let finds = result.search.run(snapshot)?;
    let finds: Vec<&str> = finds.iter().map(String::as_str).collect();
    Ok((finds != recorded).then(|| {
        format!(
            "records another result than its search has at the commit, which is:\n{}",
            shown(&finds)
        )
    }))
}

fn absent(snapshot: &Snapshot<'_>, claim: &Absent) -> anyhow::Result<Option<String>> {
    let Some(search) = &claim.search else {
        return Ok(Some(String::from(
            "says something is absent and cites no search: give the `search` that finds nothing",
        )));
    };
    if let Some(refusal) = search.refusal(snapshot)? {
        return Ok(Some(refusal));
    }
    let finds = search.run(snapshot)?;
    let finds: Vec<&str> = finds.iter().map(String::as_str).collect();
    Ok((!finds.is_empty()).then(|| {
        format!(
            "says something is absent, and its search finds it at the commit:\n{}",
            shown(&finds)
        )
    }))
}

fn shown(lines: &[&str]) -> String {
    if lines.is_empty() {
        return String::from("  nothing");
    }
    let mut shown: Vec<String> = lines
        .iter()
        .take(LINES_SHOWN)
        .map(|line| format!("  {line}"))
        .collect();
    if lines.len() > LINES_SHOWN {
        shown.push(format!("  and {} more", lines.len() - LINES_SHOWN));
    }
    shown.join("\n")
}
