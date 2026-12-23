mod cleaner;
mod git;
mod rehearsal;
mod report;
mod work;
mod workload;

pub use crate::rehearsal::{Asked, Rehearsal};
pub use crate::report::{Report, Unit};
pub use crate::work::{Worked, work};
pub use crate::workload::{Assigned, Workload};

pub const KIND: &str = "change";
pub const GATE: &str = "check";
pub const GH_VAR: &str = "SYNTHETIC_GH";
