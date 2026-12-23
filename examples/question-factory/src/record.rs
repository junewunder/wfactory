use wf::anyhow;

use serde::Deserialize;

use crate::searches::Search;

pub const EXAMPLE: &str = include_str!("example.toml");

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
}

impl Record {
    pub fn parse(text: &str) -> anyhow::Result<Record> {
        Ok(toml::from_str(text)?)
    }

    pub fn claims(&self) -> impl Iterator<Item = (&str, &str)> {
        let observed = self.observed.iter().map(|claim| (&claim.name, &claim.says));
        let absent = self.absent.iter().map(|claim| (&claim.name, &claim.says));
        let inferred = self.inferred.iter().map(|claim| (&claim.name, &claim.says));
        observed
            .chain(absent)
            .chain(inferred)
            .map(|(name, says)| (name.as_str(), says.as_str()))
    }
}
