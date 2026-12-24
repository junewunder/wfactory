use wf::anyhow;

use serde::Deserialize;

use crate::searches::Search;
use crate::snapshot::Snapshot;

pub const EXAMPLE: &str = include_str!("example.toml");
pub const SPLIT_EXAMPLE: &str = include_str!("split_example.toml");
pub const RECORDS_DIR: &str = "questions";

pub fn record_path(name: &str) -> String {
    format!("{RECORDS_DIR}/{name}.toml")
}

pub fn is_record_path(path: &str) -> bool {
    path.strip_prefix(RECORDS_DIR)
        .and_then(|rest| rest.strip_prefix('/')?.strip_suffix(".toml"))
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub question: String,
    pub commit: String,
    #[serde(default)]
    pub observed: Vec<Observed>,
    #[serde(default)]
    pub absent: Vec<Absent>,
    #[serde(default)]
    pub cited: Vec<Cited>,
    #[serde(default)]
    pub inferred: Vec<Inferred>,
    #[serde(default)]
    pub unknown: Vec<Unknown>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observed {
    pub name: String,
    pub says: String,
    pub evidence: Option<Evidence>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    Quote(Quote),
    Result(SearchResult),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    pub path: String,
    pub lines: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchResult {
    pub search: Search,
    pub finds: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Absent {
    pub name: String,
    pub says: String,
    pub search: Option<Search>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum HeldAs {
    Observed,
    Absent,
    Inferred,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cited {
    pub name: String,
    pub says: String,
    pub held_as: HeldAs,
    pub record: String,
    pub commit: String,
    pub claim: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inferred {
    pub name: String,
    pub says: String,
    #[serde(default)]
    pub rests_on: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unknown {
    pub says: String,
    pub settled_by: String,
    #[serde(default)]
    pub between: Vec<String>,
    pub left_by: Option<String>,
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

    pub fn claims(&self) -> impl Iterator<Item = (&str, &str)> {
        self.claims_held().map(|(name, says, _)| (name, says))
    }

    pub fn claims_held(&self) -> impl Iterator<Item = (&str, &str, HeldAs)> {
        let observed = self
            .observed
            .iter()
            .map(|claim| (&claim.name, &claim.says, HeldAs::Observed));
        let absent = self
            .absent
            .iter()
            .map(|claim| (&claim.name, &claim.says, HeldAs::Absent));
        let cited = self
            .cited
            .iter()
            .map(|claim| (&claim.name, &claim.says, claim.held_as));
        let inferred = self
            .inferred
            .iter()
            .map(|claim| (&claim.name, &claim.says, HeldAs::Inferred));
        observed
            .chain(absent)
            .chain(cited)
            .chain(inferred)
            .map(|(name, says, held_as)| (name.as_str(), says.as_str(), held_as))
    }
}
