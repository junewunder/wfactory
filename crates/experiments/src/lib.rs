#![deny(clippy::print_stdout, clippy::print_stderr)]

mod adoption;
mod adoptions;
mod closing;
mod comparison;
mod counts;
mod decisions;
mod design;
mod due;
mod files;
mod find;
mod finding;
mod fingerprint;
mod goal;
mod guidance;
mod id;
mod lineage;
mod look_backs;
mod migration;
mod migrations;
mod pinned;
mod plan;
mod problem;
mod record;
mod records;
mod retirement;
mod retirements;
mod route_edit;
mod rules;
mod slug;
mod text;
mod trial;
mod trials;

pub use crate::adoption::{Adoption, DefaultArm, Scope};
pub use crate::adoptions::{ADOPTIONS_DIRECTORY, Adopted, Adoptions, NewAdoption};
pub use crate::closing::{Closing, EarlierClosing};
pub use crate::comparison::{
    Answer, ArmCost, CompareError, ComparedCase, ComparedCost, ComparedFriction, Comparison,
    FEWEST_CLEAN_CASES, Reading, Summary, TooEasy,
};
pub use crate::counts::{ArmCounts, SessionCount, TrialCounts, UsageCount, count_trials};
pub use crate::design::{Design, Lack};
pub use crate::due::Due;
pub use crate::find::{Found, Matched};
pub use crate::finding::{Finding, Recommendation};
pub use crate::goal::{BadGoal, Goal};
pub use crate::guidance::{ASK_AGAIN, GUIDANCE};
pub use crate::id::{AdoptionId, BadId, Id, RetirementId};
pub use crate::lineage::{Lineage, replacement};
pub use crate::look_backs::{
    ArmSessions, FEWEST_JUDGED_SESSIONS, LOOK_BACKS_DIRECTORY, LookBack, LookBackError, LookBacks,
    LookedBack,
};
pub use crate::migration::{Implementation, Migration, Returned, Route};
pub use crate::migrations::{MIGRATIONS_DIRECTORY, Migrated, Migrations, OldImplementation};
pub use crate::pinned::{BadRewording, Pinned, Rewording};
pub use crate::plan::{PlanError, PlannedTrial, Side};
pub use crate::problem::{Problem, Problems};
pub use crate::record::{Arms, Outcome, Parent, Record, Relation};
pub use crate::records::{DIRECTORY, Error, New, Records, Targeted};
pub use crate::retirement::{Retirement, Retires};
pub use crate::retirements::{NewRetirement, RETIREMENTS_DIRECTORY, Retired, Retirements};
pub use crate::slug::{BadSlug, Slug};
pub use crate::text::{FINDING_MAX_WORDS, MAX_FINDINGS};
pub use crate::trial::{Arm, Ending, FrictionCount, Slot, Trial, Usage, Verdict, Worker};
pub use crate::trials::{TRIALS_DIRECTORY, TrialError, Trials};
pub use machines::experiment::{Event, State};
pub use machines::migration_route::{Event as RouteMove, State as RouteSide};
