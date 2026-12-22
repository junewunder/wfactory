#![deny(clippy::print_stdout, clippy::print_stderr)]

mod closing;
mod design;
mod find;
mod fingerprint;
mod goal;
mod id;
mod lineage;
mod plan;
mod problem;
mod record;
mod records;
mod rules;
mod trial;
mod trials;

pub use crate::closing::Closing;
pub use crate::design::{Design, Lack};
pub use crate::find::{Found, Matched};
pub use crate::goal::{BadGoal, Goal};
pub use crate::id::{BadId, Id};
pub use crate::lineage::{Lineage, replacement};
pub use crate::plan::{PlanError, PlannedTrial, Side};
pub use crate::problem::{Problem, Problems};
pub use crate::record::{Arms, Outcome, Parent, Record, Relation};
pub use crate::records::{DIRECTORY, Error, New, Records};
pub use crate::trial::{Arm, Ending, Slot, Trial, Usage, Verdict, Worker};
pub use crate::trials::{TRIALS_DIRECTORY, TrialError, Trials};
pub use machines::experiment::{Event, State};
