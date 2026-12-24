use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use wf::anyhow;

use crate::searches::Search;
use crate::snapshot::Snapshot;

pub const EXAMPLE: &str = include_str!("example.toml");
pub const SPLIT_EXAMPLE: &str = include_str!("split_example.toml");
pub const RENEWED_EXAMPLE: &str = include_str!("renewed_example.toml");
pub const RECORDS_DIR: &str = "questions";

pub fn record_path(name: &str) -> String {
    format!("{RECORDS_DIR}/{name}.toml")
}

pub fn record_name(path: &str) -> Option<&str> {
    path.strip_prefix(RECORDS_DIR)
        .and_then(|rest| rest.strip_prefix('/')?.strip_suffix(".toml"))
        .filter(|name| !name.is_empty() && !name.contains('/'))
}

pub fn is_record_path(path: &str) -> bool {
    record_name(path).is_some()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub question: String,
    pub commit: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observed: Vec<Observed>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent: Vec<Absent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cited: Vec<Cited>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inferred: Vec<Inferred>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<Unknown>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observed {
    pub name: String,
    pub says: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    Quote(Quote),
    Result(SearchResult),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    pub path: String,
    pub lines: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchResult {
    pub search: Search,
    pub finds: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Absent {
    pub name: String,
    pub says: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<Search>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum HeldAs {
    Observed,
    Absent,
    Inferred,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cited {
    pub name: String,
    pub says: String,
    pub held_as: HeldAs,
    pub record: String,
    pub commit: String,
    pub claim: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inferred {
    pub name: String,
    pub says: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rests_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unknown {
    pub says: String,
    pub settled_by: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub between: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
}

impl Record {
    pub fn parse(text: &str) -> anyhow::Result<Record> {
        Ok(toml::from_str(text)?)
    }

    pub fn at(snapshot: &Snapshot<'_>, path: &str) -> anyhow::Result<Result<Record, String>> {
        let commit = snapshot.commit();
        if !is_record_path(path) {
            return Ok(Err(format!(
                "{path:?}, which is no record's path: a record is {RECORDS_DIR}/<name>.toml"
            )));
        }
        let Some(text) = snapshot.file(path)? else {
            return Ok(Err(format!("{path}, which is no file at {commit}")));
        };
        Ok(Record::parse(&text)
            .map_err(|error| format!("{path}, which cannot be read at {commit}: {error}")))
    }

    pub fn claims(&self) -> impl Iterator<Item = Claim<'_>> {
        let observed = self.observed.iter().map(Claim::Observed);
        let absent = self.absent.iter().map(Claim::Absent);
        let cited = self.cited.iter().map(Claim::Cited);
        let inferred = self.inferred.iter().map(Claim::Inferred);
        observed.chain(absent).chain(cited).chain(inferred)
    }

    pub fn standing_claims(&self) -> impl Iterator<Item = Claim<'_>> {
        let replaced = self.replaced();
        self.claims()
            .filter(move |claim| !replaced.contains(claim.name()))
    }

    pub fn replaced(&self) -> BTreeSet<&str> {
        self.successors().into_keys().collect()
    }

    pub fn successors(&self) -> BTreeMap<&str, Vec<String>> {
        let claims = self
            .claims()
            .map(|claim| (claim.replaces(), format!("{:?}", claim.name())));
        let unknowns = self
            .unknown
            .iter()
            .map(|unknown| (&unknown.replaces[..], format!("unknown {:?}", unknown.says)));
        let mut successors: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (replaces, successor) in claims.chain(unknowns) {
            for replaced in replaces {
                successors
                    .entry(replaced)
                    .or_default()
                    .push(successor.clone());
            }
        }
        successors
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim<'r> {
    Observed(&'r Observed),
    Absent(&'r Absent),
    Cited(&'r Cited),
    Inferred(&'r Inferred),
}

impl<'r> Claim<'r> {
    pub fn name(self) -> &'r str {
        match self {
            Claim::Observed(claim) => &claim.name,
            Claim::Absent(claim) => &claim.name,
            Claim::Cited(claim) => &claim.name,
            Claim::Inferred(claim) => &claim.name,
        }
    }

    pub fn says(self) -> &'r str {
        match self {
            Claim::Observed(claim) => &claim.says,
            Claim::Absent(claim) => &claim.says,
            Claim::Cited(claim) => &claim.says,
            Claim::Inferred(claim) => &claim.says,
        }
    }

    pub fn held_as(self) -> HeldAs {
        match self {
            Claim::Observed(_) => HeldAs::Observed,
            Claim::Absent(_) => HeldAs::Absent,
            Claim::Cited(claim) => claim.held_as,
            Claim::Inferred(_) => HeldAs::Inferred,
        }
    }

    pub fn at(self) -> Option<&'r str> {
        match self {
            Claim::Observed(claim) => claim.at.as_deref(),
            Claim::Absent(claim) => claim.at.as_deref(),
            Claim::Cited(claim) => claim.at.as_deref(),
            Claim::Inferred(_) => None,
        }
    }

    pub fn replaces(self) -> &'r [String] {
        match self {
            Claim::Observed(claim) => &claim.replaces,
            Claim::Absent(claim) => &claim.replaces,
            Claim::Cited(claim) => &claim.replaces,
            Claim::Inferred(claim) => &claim.replaces,
        }
    }

    pub fn as_toml(self) -> anyhow::Result<String> {
        match self {
            Claim::Observed(claim) => alone("observed", claim),
            Claim::Absent(claim) => alone("absent", claim),
            Claim::Cited(claim) => alone("cited", claim),
            Claim::Inferred(claim) => alone("inferred", claim),
        }
    }
}

fn alone(table: &str, claim: &impl Serialize) -> anyhow::Result<String> {
    Ok(toml::to_string_pretty(&BTreeMap::from([(table, [claim])]))?)
}
