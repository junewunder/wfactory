use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;

use wf::anyhow;

use crate::record::{
    Absent, Cited, Claim, Evidence, Observed, Quote, Record, SearchResult, is_record_path,
};
use crate::snapshot::{Snapshot, stays_inside, without_end_slash};

const LINES_SHOWN: usize = 20;

pub fn problems(root: &Path, record: &Record) -> anyhow::Result<Vec<String>> {
    Sources::new(root).problems(record)
}

pub fn shape(record: &Record) -> Vec<String> {
    let mut problems = wording(record);
    problems.extend(names(record));
    problems.extend(foundations(record));
    problems.extend(replacements(record));
    problems.extend(unknowns(record));
    problems
}

pub fn no_commit(record: &Record) -> String {
    format!(
        "`commit` is {:?}, which is no commit in this repository: give a commit's whole id, since a branch or a short id can come to mean another commit, and fetch it if only the remote has it",
        record.commit
    )
}

pub struct Sources<'r> {
    root: &'r Path,
    read: BTreeMap<(String, String), Result<Rc<Record>, String>>,
}

impl<'r> Sources<'r> {
    pub fn new(root: &'r Path) -> Sources<'r> {
        Sources {
            root,
            read: BTreeMap::new(),
        }
    }

    fn problems(&mut self, record: &Record) -> anyhow::Result<Vec<String>> {
        let mut problems = shape(record);
        if Snapshot::at(self.root, &record.commit)?.is_none() {
            problems.push(no_commit(record));
            return Ok(problems);
        }
        for claim in record.claims() {
            let problem = self.problem(record, claim)?;
            problems.extend(problem.map(|problem| about(claim.name(), &problem)));
        }
        Ok(problems)
    }

    pub fn problem(&mut self, record: &Record, claim: Claim<'_>) -> anyhow::Result<Option<String>> {
        let commit = claim.at().unwrap_or(&record.commit);
        let Some(snapshot) = Snapshot::at(self.root, commit)? else {
            return Ok(Some(format!(
                "takes its evidence `at` {commit:?}, which is no commit in this repository: give the commit's whole id"
            )));
        };
        match claim {
            Claim::Observed(claim) => observed(&snapshot, claim),
            Claim::Absent(claim) => absent(&snapshot, claim),
            Claim::Cited(claim) => Ok(match self.cited_by(&snapshot, claim)? {
                Ok(source) => cited(&source, claim),
                Err(why) => Some(why),
            }),
            Claim::Inferred(_) => Ok(None),
        }
    }

    pub fn cited_by(
        &mut self,
        snapshot: &Snapshot<'_>,
        claim: &Cited,
    ) -> anyhow::Result<Result<Rc<Record>, String>> {
        let Cited { record, commit, .. } = claim;
        let Some(landed) = Snapshot::at(self.root, commit)? else {
            return Ok(Err(format!(
                "cites {record} at {commit:?}, which is no commit in this repository: give the whole id of the commit it landed at"
            )));
        };
        if !snapshot.follows(commit)? {
            return Ok(Err(format!(
                "cites {record} at {commit}, which the commit this claim is read at does not come after: cite a record that had landed by then"
            )));
        }
        self.holding(&landed, record)
    }

    fn holding(
        &mut self,
        landed: &Snapshot<'_>,
        path: &str,
    ) -> anyhow::Result<Result<Rc<Record>, String>> {
        let place = (path.to_owned(), landed.commit().to_owned());
        if let Some(known) = self.read.get(&place) {
            return Ok(known.clone());
        }
        let read = match Record::at(landed, path)? {
            Err(why) => Err(format!("cites {why}")),
            Ok(record) => {
                let problems = self.problems(&record)?;
                if problems.is_empty() {
                    Ok(Rc::new(record))
                } else {
                    Err(format!(
                        "cites {path} at {}, which does not hold itself:\n{}",
                        landed.commit(),
                        problems.join("\n")
                    ))
                }
            }
        };
        self.read.insert(place, read.clone());
        Ok(read)
    }
}

fn cited(source: &Record, claim: &Cited) -> Option<String> {
    let Cited {
        record,
        commit,
        claim: name,
        held_as,
        ..
    } = claim;
    let Some(held) = source.claims().find(|held| held.name() == name) else {
        let held: Vec<&str> = source.standing_claims().map(Claim::name).collect();
        return Some(format!(
            "cites {name:?} in {record}, which holds no claim of that name at {commit}, only: {}",
            held.join(", ")
        ));
    };
    if let Some(successors) = source.successors().get(name.as_str()) {
        return Some(format!(
            "cites {name:?} in {record}, which holds it as replaced by {} at {commit}: cite what replaced it",
            successors.join(" and ")
        ));
    }
    let (says, held) = (held.says(), held.held_as());
    if held != *held_as {
        return Some(format!(
            "cites {name:?} in {record} as {held_as}, and that record holds it as {held}: write `held_as = \"{held}\"`"
        ));
    }
    (says != claim.says).then(|| {
        format!("says something else than {name:?} in {record}, which it cites: copy its `says`, which is {says:?}, and draw what follows from it in an [[inferred]] claim")
    })
}

fn unknowns(record: &Record) -> Vec<String> {
    let known: BTreeSet<&str> = record.claims().map(Claim::name).collect();
    let mut problems = Vec::new();
    for unknown in &record.unknown {
        let says = &unknown.says;
        for name in &unknown.between {
            if !known.contains(name.as_str()) {
                problems.push(format!(
                    "unknown {says:?} is between {name:?} and another, and no claim has that name: keep each claim it is between, by its `name` in this record"
                ));
            }
        }
        let sides: BTreeSet<&String> = unknown.between.iter().collect();
        if sides.len() == 1 {
            problems.push(format!(
                "unknown {says:?} names one claim in `between`: name each claim that contradicts another"
            ));
        }
        if let Some(path) = &unknown.left_by
            && !is_record_path(path)
        {
            problems.push(format!(
                "unknown {says:?} is left by {path:?}, which is no record's path: give the smaller question's, such as questions/price-parsing.toml"
            ));
        }
    }
    problems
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
    for (name, says) in record.claims().map(|claim| (claim.name(), claim.says())) {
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
    for (name, says) in record.claims().map(|claim| (claim.name(), claim.says())) {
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
    let known: BTreeSet<&str> = record.claims().map(Claim::name).collect();
    let rests_on: BTreeMap<&str, &[String]> = record
        .inferred
        .iter()
        .map(|claim| (claim.name.as_str(), claim.rests_on.as_slice()))
        .collect();
    let replaced = record.replaced();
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
            } else if replaced.contains(name.as_str()) && !replaced.contains(claim.name.as_str()) {
                problems.push(about(
                    &claim.name,
                    &format!(
                        "rests on {name:?}, which this record holds as replaced: write a claim that `replaces` {:?} and rests on what holds now, or an [[unknown]] that does",
                        claim.name
                    ),
                ));
            }
        }
        if comes_back_to(&claim.name, &rests_on) {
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

fn replacements(record: &Record) -> Vec<String> {
    let known: BTreeSet<&str> = record.claims().map(Claim::name).collect();
    let replaces: BTreeMap<&str, &[String]> = record
        .claims()
        .map(|claim| (claim.name(), claim.replaces()))
        .collect();
    let mut problems = Vec::new();
    for (name, successors) in record.successors() {
        if !known.contains(name) {
            problems.push(format!(
                "{} replaces {name:?}, and no claim has that name: keep the replaced claim as it was, beside what replaces it",
                successors.join(" and ")
            ));
        }
    }
    for name in replaces.keys() {
        if comes_back_to(name, &replaces) {
            problems.push(about(
                name,
                "replaces itself: give the claim that holds now a name of its own, and keep the old one beside it",
            ));
        }
    }
    problems
}

fn comes_back_to(start: &str, leads_to: &BTreeMap<&str, &[String]>) -> bool {
    let next_of = |name: &str| {
        leads_to
            .get(name)
            .into_iter()
            .flat_map(|names| names.iter())
            .map(String::as_str)
    };
    let mut reached = BTreeSet::new();
    let mut next: Vec<&str> = next_of(start).collect();
    while let Some(name) = next.pop() {
        if reached.insert(name) {
            next.extend(next_of(name));
        }
    }
    reached.contains(start)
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

pub fn quoted(snapshot: &Snapshot<'_>, quote: &Quote) -> anyhow::Result<Option<String>> {
    let lines: Vec<&str> = quote.lines.lines().collect();
    if quote.lines.trim().is_empty() {
        return Ok(Some(format!("quotes no text from {}", quote.path)));
    }
    let read = without_end_slash(&quote.path);
    if is_record_path(read) {
        return Ok(Some(format!(
            "quotes the record {read}, which says what someone concluded, not what the repository holds: cite its claim with [[cited]]"
        )));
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

pub fn shown(lines: &[&str]) -> String {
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
