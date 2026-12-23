#![deny(clippy::print_stdout, clippy::print_stderr)]

mod adoption;
mod adoptions;
mod closing;
mod comparison;
mod counts;
mod design;
mod files;
mod find;
mod finding;
mod fingerprint;
mod goal;
mod id;
mod lineage;
mod plan;
mod problem;
mod record;
mod records;
mod rules;
mod text;
mod trial;
mod trials;

pub use crate::adoption::{Adoption, DefaultArm, Scope};
pub use crate::adoptions::{ADOPTIONS_DIRECTORY, Adopted, Adoptions, NewAdoption};
pub use crate::closing::{Closing, EarlierClosing};
pub use crate::comparison::{
    Answer, CompareError, ComparedCase, ComparedFriction, Comparison, FEWEST_CLEAN_CASES, Reading,
    Summary,
};
pub use crate::counts::{ArmCounts, SessionCount, TrialCounts, UsageCount, count_trials};
pub use crate::design::{Design, Lack};
pub use crate::find::{Found, Matched};
pub use crate::finding::{Finding, Recommendation};
pub use crate::goal::{BadGoal, Goal};
pub use crate::id::{AdoptionId, BadId, Id};
pub use crate::lineage::{Lineage, replacement};
pub use crate::plan::{PlanError, PlannedTrial, Side};
pub use crate::problem::{Problem, Problems};
pub use crate::record::{Arms, Outcome, Parent, Record, Relation};
pub use crate::records::{DIRECTORY, Error, New, Records};
pub use crate::text::{FINDING_MAX_WORDS, MAX_FINDINGS};
pub use crate::trial::{Arm, Ending, FrictionCount, Slot, Trial, Usage, Verdict, Worker};
pub use crate::trials::{TRIALS_DIRECTORY, TrialError, Trials};
pub use machines::experiment::{Event, State};
