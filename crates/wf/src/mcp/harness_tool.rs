use serde_json::Value;

use super::{Served, Server};
use crate::describe::OwnersSession;
use crate::tool_answer::Answer;

pub use super::calls::Beside;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    First,
    BeforeTheFactorys,
    AmongTheFactorys,
    AfterTheFactorys,
}

#[derive(Clone, Copy)]
pub struct HarnessTool {
    pub name: &'static str,
    pub says: &'static str,
    pub lanes_sessions: bool,
    pub owners_sessions: fn(&OwnersSession) -> bool,
    pub(crate) waits: bool,
    pub(crate) beside: Beside,
    pub place: fn(&Served) -> Place,
    pub offer: fn(&Server<'_>) -> Option<Value>,
    pub(crate) call: fn(&mut Server<'_>, Value) -> Answer,
}
