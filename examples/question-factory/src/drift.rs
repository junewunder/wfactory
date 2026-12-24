use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use wf::anyhow;

use crate::check::{Sources, no_commit, quoted, shape, shown};
use crate::record::{Absent, Cited, Claim, Evidence, Quote, Record, SearchResult};
use crate::snapshot::Snapshot;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reads", content = "why", rename_all = "snake_case")]
pub enum Reads {
    Current,
    Due(String),
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DueClaim {
    pub claim: String,
    pub why: String,
}

pub type ClaimsRead = BTreeMap<String, Reads>;

pub struct Drift<'r> {
    root: &'r Path,
    tip: Snapshot<'r>,
    sources: Sources<'r>,
    cited: BTreeMap<(String, String), ClaimsRead>,
}

impl<'r> Drift<'r> {
    pub fn at(root: &'r Path, tip: &'r str) -> anyhow::Result<Drift<'r>> {
        let snapshot = Snapshot::at(root, tip)?.ok_or_else(|| {
            anyhow::anyhow!("{tip:?} is no commit in this repository: give a commit's whole id")
        })?;
        Ok(Drift {
            root,
            tip: snapshot,
            sources: Sources::new(root),
            cited: BTreeMap::new(),
        })
    }

    pub fn records(&self) -> anyhow::Result<Vec<String>> {
        self.tip.records()
    }

    pub fn record(&self, path: &str) -> anyhow::Result<Result<Record, String>> {
        Record::at(&self.tip, path)
    }

    pub fn claims_read(&mut self, record: &Record) -> ClaimsRead {
        let all_unknown = |why: &str| {
            record
                .standing_claims()
                .map(|claim| (claim.name().to_owned(), Reads::Unknown(why.to_owned())))
                .collect()
        };
        let problems = shape(record);
        if !problems.is_empty() {
            return all_unknown(&format!(
                "its record does not hold:\n{}",
                problems.join("\n")
            ));
        }
        match Snapshot::at(self.root, &record.commit) {
            Ok(Some(_)) => {}
            Ok(None) => return all_unknown(&no_commit(record)),
            Err(error) => return all_unknown(&format!("{error:#}")),
        }
        let mut read = ClaimsRead::new();
        for claim in record.standing_claims() {
            if !matches!(claim, Claim::Inferred(_)) {
                let reads = self
                    .evidence_reads(record, claim)
                    .unwrap_or_else(|error| Reads::Unknown(format!("{error:#}")));
                read.insert(claim.name().to_owned(), reads);
            }
        }
        let rests_on: BTreeMap<&str, &[String]> = record
            .inferred
            .iter()
            .map(|claim| (claim.name.as_str(), claim.rests_on.as_slice()))
            .collect();
        for claim in record.standing_claims() {
            infer(claim.name(), &rests_on, &mut read);
        }
        read
    }

    fn evidence_reads(&mut self, record: &Record, claim: Claim<'_>) -> anyhow::Result<Reads> {
        if let Some(problem) = self.sources.problem(record, claim)? {
            return Ok(Reads::Unknown(format!(
                "its evidence does not hold at its own commit, so no program can tell what changed: it {problem}"
            )));
        }
        let own = claim.at().unwrap_or(&record.commit);
        let changed = match claim {
            Claim::Observed(claim) => match &claim.evidence {
                Some(Evidence::Quote(quote)) => self.quote_changed(own, quote)?,
                Some(Evidence::Result(result)) => self.result_changed(result)?,
                None => None,
            },
            Claim::Absent(claim) => self.now_present(claim)?,
            Claim::Cited(claim) => return self.cited_reads(own, claim),
            Claim::Inferred(_) => None,
        };
        Ok(changed.map_or(Reads::Current, Reads::Due))
    }

    fn quote_changed(&self, own: &str, quote: &Quote) -> anyhow::Result<Option<String>> {
        if quoted(&self.tip, quote)?.is_none() {
            return Ok(None);
        }
        let Quote { path, lines } = quote;
        let lines: Vec<&str> = lines.lines().collect();
        let by = match self.lost_by(own, quote) {
            Ok(Some(change)) => format!("Changed by {change}"),
            Ok(None) => format!("No one commit between {own} and there changed them"),
            Err(error) => format!("The commit that changed them could not be looked up: {error:#}"),
        };
        Ok(Some(format!(
            "{path} no longer holds the lines it quotes:\n{}\n{by}",
            shown(&lines)
        )))
    }

    fn lost_by(&self, own: &str, quote: &Quote) -> anyhow::Result<Option<String>> {
        let holds = |commit: &str| -> anyhow::Result<bool> {
            let snapshot = Snapshot::at(self.root, commit)?
                .ok_or_else(|| anyhow::anyhow!("{commit} is no commit in this repository"))?;
            Ok(quoted(&snapshot, quote)?.is_none())
        };
        for change in self.tip.changes_since(own, &quote.path)? {
            if change.parents.is_empty() || holds(&change.commit)? {
                continue;
            }
            let mut held_before = true;
            for parent in &change.parents {
                held_before = held_before && holds(parent)?;
            }
            if held_before {
                return Ok(Some(format!("{}: {}", change.commit, change.subject)));
            }
        }
        Ok(None)
    }

    fn result_changed(&self, result: &SearchResult) -> anyhow::Result<Option<String>> {
        let search = &result.search;
        if let Some(refusal) = search.refusal(&self.tip)? {
            return Ok(Some(format!(
                "its search cannot run any more: it {refusal}"
            )));
        }
        let wherever = |found: &str| search.wherever_it_stands(found);
        let recorded: Vec<String> = result.finds.lines().map(wherever).collect();
        let finds: Vec<String> = search
            .run(&self.tip)?
            .iter()
            .map(|found| wherever(found))
            .collect();
        let gone = left_over(&recorded, &finds);
        let new = left_over(&finds, &recorded);
        let parts: Vec<String> = [("no longer finds", gone), ("now also finds", new)]
            .into_iter()
            .filter(|(_, lines)| !lines.is_empty())
            .map(|(what, lines)| format!("its search {what}:\n{}", shown(&lines)))
            .collect();
        Ok((!parts.is_empty()).then(|| parts.join("\n")))
    }

    fn now_present(&self, claim: &Absent) -> anyhow::Result<Option<String>> {
        let Some(search) = &claim.search else {
            return Ok(None);
        };
        if let Some(refusal) = search.refusal(&self.tip)? {
            return Ok(Some(format!(
                "its search cannot run any more: it {refusal}"
            )));
        }
        let finds: Vec<String> = search
            .run(&self.tip)?
            .iter()
            .map(|found| search.wherever_it_stands(found))
            .collect();
        let finds: Vec<&str> = finds.iter().map(String::as_str).collect();
        Ok((!finds.is_empty()).then(|| format!("its search now finds:\n{}", shown(&finds))))
    }

    fn cited_reads(&mut self, own: &str, claim: &Cited) -> anyhow::Result<Reads> {
        let Cited {
            record,
            commit,
            claim: name,
            ..
        } = claim;
        if self.tip.file(record)?.is_some() {
            let now = match self.record(record)? {
                Ok(now) => now,
                Err(why) => {
                    return Ok(Reads::Unknown(format!(
                        "it cites {name:?} in {why}, so no program can tell whether that claim was replaced"
                    )));
                }
            };
            if let Some(successors) = now.successors().get(name.as_str()) {
                return Ok(Reads::Due(format!(
                    "it cites {name:?} in {record}, which has replaced that with {}",
                    successors.join(" and ")
                )));
            }
        }
        let place = (record.clone(), commit.clone());
        if !self.cited.contains_key(&place) {
            let read_at = Snapshot::at(self.root, own)?
                .ok_or_else(|| anyhow::anyhow!("{own} is no commit in this repository"))?;
            let source = self
                .sources
                .cited_by(&read_at, claim)?
                .map_err(|why| anyhow::anyhow!("it {why}"))?;
            let read = self.claims_read(&source);
            self.cited.insert(place.clone(), read);
        }
        let read = self.cited.get(&place).and_then(|read| read.get(name));
        let through = |why: &str| format!("it cites {name:?} in {record}, and there {why}");
        Ok(match read {
            Some(Reads::Current) => Reads::Current,
            Some(Reads::Due(why)) => Reads::Due(through(why)),
            Some(Reads::Unknown(why)) => Reads::Unknown(through(why)),
            None => Reads::Unknown(through("no claim of that name stands")),
        })
    }
}

fn infer(name: &str, rests_on: &BTreeMap<&str, &[String]>, read: &mut ClaimsRead) {
    if read.contains_key(name) {
        return;
    }
    let foundations = rests_on.get(name).copied().unwrap_or_default();
    for foundation in foundations {
        infer(foundation, rests_on, read);
    }
    let those = |wanted: fn(Option<&Reads>) -> bool| {
        let named: BTreeSet<String> = foundations
            .iter()
            .filter(|name| wanted(read.get(*name)))
            .map(|name| format!("{name:?}"))
            .collect();
        (!named.is_empty()).then(|| named.into_iter().collect::<Vec<_>>().join(" and "))
    };
    let reads = if let Some(due) = those(|reads| matches!(reads, Some(Reads::Due(_)))) {
        Reads::Due(format!("it rests on {due}, whose evidence changed"))
    } else if let Some(unknown) = those(|reads| !matches!(reads, Some(Reads::Current))) {
        Reads::Unknown(format!("it rests on {unknown}, which cannot be checked"))
    } else {
        Reads::Current
    };
    read.insert(name.to_owned(), reads);
}

fn left_over<'l>(lines: &'l [String], taken: &[String]) -> Vec<&'l str> {
    let mut taken_times: BTreeMap<&str, usize> = BTreeMap::new();
    for line in taken {
        *taken_times.entry(line).or_default() += 1;
    }
    lines
        .iter()
        .map(String::as_str)
        .filter(|line| match taken_times.get_mut(line) {
            Some(times) if *times > 0 => {
                *times -= 1;
                false
            }
            _ => true,
        })
        .collect()
}

pub fn due(read: ClaimsRead) -> Vec<DueClaim> {
    read.into_iter()
        .filter_map(|(claim, reads)| match reads {
            Reads::Due(why) => Some(DueClaim { claim, why }),
            Reads::Current | Reads::Unknown(_) => None,
        })
        .collect()
}
