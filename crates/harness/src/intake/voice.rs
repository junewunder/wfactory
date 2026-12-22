use serde::{Deserialize, Serialize};
use wf::UnitId;

use crate::propose::source_keys;

const MARK_OPENS: &str = "<!-- written by wfactory unit ";
const MARK_CLOSES: &str = " -->";
const OWNER: &str = "OWNER";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Voice {
    Factory,
    Owner,
    SomeoneElse,
}

impl Voice {
    pub fn of(text: &str, association: &str) -> Voice {
        if marked_by(text).is_some() || source_keys(text).next().is_some() {
            Voice::Factory
        } else if association == OWNER {
            Voice::Owner
        } else {
            Voice::SomeoneElse
        }
    }
}

pub fn marked(text: &str, unit: UnitId) -> String {
    format!("{MARK_OPENS}{unit}{MARK_CLOSES}\n\n{text}")
}

pub fn marked_by(text: &str) -> Option<UnitId> {
    text.lines().find_map(|line| {
        line.trim_end()
            .strip_prefix(MARK_OPENS)?
            .strip_suffix(MARK_CLOSES)?
            .parse()
            .ok()
            .map(UnitId)
    })
}
