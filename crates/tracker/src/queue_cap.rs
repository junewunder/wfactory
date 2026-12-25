use std::fmt::Display;
use std::num::NonZeroU32;

use serde::Serialize;

use crate::Run;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueCap {
    Factorys(u32),
    Runs(NonZeroU32),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NewQueueCap {
    #[default]
    Keep,
    Runs(NonZeroU32),
    Factorys,
}

impl QueueCap {
    pub fn of(run: Option<&Run>, factorys: u32) -> QueueCap {
        run.and_then(|run| run.queue_cap)
            .map_or(QueueCap::Factorys(factorys), QueueCap::Runs)
    }

    pub fn number(self) -> u32 {
        match self {
            QueueCap::Factorys(number) => number,
            QueueCap::Runs(number) => number.get(),
        }
    }
}

impl From<u32> for QueueCap {
    fn from(factorys: u32) -> QueueCap {
        QueueCap::Factorys(factorys)
    }
}

impl Display for QueueCap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueueCap::Factorys(number) => write!(f, "the factory's cap of {number}"),
            QueueCap::Runs(number) => write!(f, "the run's cap of {number}"),
        }
    }
}
