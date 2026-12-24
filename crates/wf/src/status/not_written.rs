use std::time::Duration;

use serde::Serialize;
use store::Store;

use crate::logging::NotLogged;

pub const LOG_LIMIT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Record {
    Log,
    State,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotWritten {
    pub part: Record,
    pub why: String,
    #[serde(skip)]
    pub write_was_refused: bool,
}

impl NotWritten {
    pub fn so_far(store: &Store, log: Option<NotLogged>) -> Vec<NotWritten> {
        let log = log.map(|log| NotWritten {
            part: Record::Log,
            why: log.why,
            write_was_refused: log.write_was_refused,
        });
        let state = store.not_written().map(|why| NotWritten {
            part: Record::State,
            why: why.to_owned(),
            write_was_refused: true,
        });
        log.into_iter().chain(state).collect()
    }

    pub(super) fn says(&self) -> String {
        let what = match self.part {
            Record::Log => "the log",
            Record::State => "the state database",
        };
        format!("{what} could not be written ({})", self.why)
    }

    pub(super) fn line(&self) -> String {
        let so = match self.part {
            Record::Log => "what this status saw is not in it",
            Record::State => "what is shown of jobs is as seen now, and not recorded",
        };
        format!("{}: {so}\n", self.says())
    }
}
