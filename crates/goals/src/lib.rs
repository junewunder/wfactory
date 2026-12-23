#![deny(clippy::print_stdout, clippy::print_stderr)]

mod gate_passes;
mod grouped;
mod listing;
mod measures;
mod names;
mod owner_needs;
mod owner_view;
mod progress;
mod records;
mod report;
mod run_summary;
mod work;

pub use crate::gate_passes::GatePasses;
pub use crate::grouped::{Goal, GoalIssue, Goals, goal_in_the_same_repo};
pub use crate::listing::{LISTING_FILE, Listed, Listing, Parent};
pub use crate::measures::{Counted, Measure, Measures, Named, Repeated, Unknown, measures};
pub use crate::names::{Name, Prose};
pub use crate::owner_needs::{BelongsTo, Choice, NeedsTheOwner, OpenQuestion, ToRequeue};
pub use crate::owner_view::{
    Correction, MistakeName, OnGoal, Remark, Seen, ViewError, correct, open_corrections,
    record_changes, see,
};
pub use crate::progress::{
    Demonstrated, Fact, Furthest, Landed, Progress, Proposed, Sources, landed_on,
};
pub use crate::report::{
    Asked, Evidence, GoalReport, Merged, NotShown, Passed, Report, Stuck, Uncertain, Unsure, Works,
    report,
};
pub use crate::run_summary::{
    LandedForGoal, LandedInRun, RUN_SUMMARIES_DIR, RunSummary, StillOpen, last_run_summary,
    run_summary, summarize_run,
};
pub use crate::work::{PullRequest, UnitWork, Work};
