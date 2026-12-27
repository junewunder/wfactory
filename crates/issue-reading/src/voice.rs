use std::fmt;

use lane::{AccountRole, May};
use serde::{Deserialize, Serialize};
use tracker::UnitId;

const MARK_OPENS: &str = "<!-- written by wfactory unit ";
const MARK_NAMES: &str = ", ";
const PIECE: &str = "piece ";
const DEFECT: &str = "defect ";
const FURTHER: &str = "further findings ";
const MARK_CLOSES: &str = " -->";
pub const SOURCE_LINE: &str = "Proposed by wfactory from the source key: ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Voice {
    Factory,
    Owner,
    Approver,
    UnknownRole,
    SomeoneElse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named<'a> {
    Piece(&'a str),
    Defect(&'a str),
    Further(&'a str),
}

impl<'a> Named<'a> {
    fn read(text: &'a str) -> Option<Named<'a>> {
        text.strip_prefix(PIECE)
            .map(Named::Piece)
            .or_else(|| text.strip_prefix(DEFECT).map(Named::Defect))
            .or_else(|| text.strip_prefix(FURTHER).map(Named::Further))
    }
}

impl fmt::Display for Named<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Named::Piece(key) => write!(f, "{PIECE}{key}"),
            Named::Defect(fingerprint) => write!(f, "{DEFECT}{fingerprint}"),
            Named::Further(of) => write!(f, "{FURTHER}{of}"),
        }
    }
}

impl Voice {
    pub fn of(
        text: &str,
        role: impl FnOnce() -> Result<AccountRole, String>,
    ) -> Result<Voice, String> {
        if marked_by(text).is_some() || source_keys(text).next().is_some() {
            return Ok(Voice::Factory);
        }
        let role = role()?;
        Ok(if role.may_approve() {
            Voice::Approver
        } else if role.may == May::Unknown {
            Voice::UnknownRole
        } else {
            Voice::SomeoneElse
        })
    }

    pub fn speaks_for_project(self) -> bool {
        matches!(self, Voice::Approver | Voice::Owner)
    }

    pub fn who(voice: Option<Voice>) -> &'static str {
        match voice {
            Some(Voice::Owner) => "the owner",
            Some(Voice::Approver) => "a project approver",
            Some(Voice::Factory) => "the factory",
            Some(Voice::UnknownRole) => "someone else whose role is unknown",
            Some(Voice::SomeoneElse) => "someone else",
            None => "an unknown voice",
        }
    }
}

pub fn source_keys(body: &str) -> impl Iterator<Item = &str> {
    body.lines()
        .filter_map(|line| line.strip_prefix(SOURCE_LINE).map(str::trim))
}

pub fn marked(text: &str, unit: UnitId) -> String {
    format!("{MARK_OPENS}{unit}{MARK_CLOSES}\n\n{text}")
}

pub fn marked_as(text: &str, unit: UnitId, named: Named<'_>) -> String {
    format!("{MARK_OPENS}{unit}{MARK_NAMES}{named}{MARK_CLOSES}\n\n{text}")
}

pub fn marked_by(text: &str) -> Option<UnitId> {
    mark(text).map(|(unit, _)| unit)
}

pub fn named_in_mark(text: &str) -> Option<Named<'_>> {
    mark(text)?.1
}

fn mark(text: &str) -> Option<(UnitId, Option<Named<'_>>)> {
    text.lines().find_map(|line| {
        let inside = line
            .trim_end()
            .strip_prefix(MARK_OPENS)?
            .strip_suffix(MARK_CLOSES)?;
        let (unit, named) = match inside.split_once(MARK_NAMES) {
            Some((unit, named)) => (unit, Some(Named::read(named)?)),
            None => (inside, None),
        };
        Some((UnitId(unit.parse().ok()?), named))
    })
}
