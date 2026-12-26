use std::fmt::{Display, Formatter};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Job,
    Rule,
    Guide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retired {
    pub kind: Kind,
    pub name: &'static str,
    pub replaced_by: Option<&'static str>,
    pub record: &'static str,
}

pub const LIST: &str = "RETIRED in crates/harness/src/retired.rs";

pub const RETIRED: &[Retired] = &[];

impl Display for Kind {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Kind::Job => "job",
            Kind::Rule => "rule",
            Kind::Guide => "guide",
        })
    }
}

impl Display for Retired {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let Retired {
            kind,
            name,
            replaced_by,
            record,
        } = self;
        write!(
            f,
            "the {kind} {name:?} is retired, as {record} records, and no arm has it. "
        )?;
        match replaced_by {
            Some(replacement) => write!(f, "What replaces it: {replacement}"),
            None => f.write_str("Nothing replaces it"),
        }
    }
}

pub fn refuse(retired: &[Retired], kind: Kind, name: &str) -> Result<(), String> {
    match retired
        .iter()
        .find(|entry| entry.kind == kind && entry.name == name)
    {
        Some(entry) => Err(format!("{entry}. Leave this change out of the arm's name")),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
