#![deny(clippy::print_stdout, clippy::print_stderr)]

mod correction_comments;
mod digest;
mod free_text;
mod gate_passes;
mod grouped;
mod listing;
mod measures;
mod names;
mod owner_needs;
mod owner_view;
mod posted;
mod progress;
mod records;
mod replies;
mod report;
mod run_summary;
mod since;
mod told;
mod tried;
mod usage;
mod work;

pub use crate::correction_comments::is_correction;
pub use crate::digest::Digest;
pub use crate::free_text::{FreeText, Places};
pub use crate::gate_passes::GatePasses;
pub use crate::grouped::{Goal, GoalIssue, Goals, goal_in_the_same_repo};
pub use crate::listing::{LISTING_FILE, Listed, Listing, Parent, reason_in};
pub use crate::measures::{Counted, Measure, Measures, Named, Repeated, Unknown, measures};
pub use crate::names::Name;
pub use crate::owner_needs::{BelongsTo, Choice, NeedsTheOwner, OpenQuestion, ToRequeue};
pub use crate::owner_view::{
    Correction, MistakeName, OnGoal, OwnerView, Remark, Seen, ViewError, open_corrections,
    record_changes,
};
pub use crate::posted::{CommentWrite, DIGEST_TARGET_FILE, DigestTarget, Posting, Wrote};
pub use crate::progress::{
    Demonstrated, Fact, Furthest, InTheRun, Landed, Progress, Proposed, Sources, landed_on,
};
pub use crate::replies::Reply;
pub use crate::report::{
    Answered, Asked, Compared, Departure, Evidence, GoalReport, Group, Known, Merged, NotShown,
    Passed, PickedFor, Recorded, Report, Stuck, Uncertain, Unsure, Works, report,
};
pub use crate::run_summary::{
    LandedForGoal, LandedInRun, RUN_SUMMARIES_DIR, RunSummary, StillOpen, last_run_summary,
    run_summary, summarize_run,
};
pub use crate::since::Unchanged;
pub use crate::told::{Pick, Scope, TOLD_OWNER, Told};
pub use crate::tried::{Experiments, OnRecord, StillAsked, Tried};
pub use crate::work::{PullRequest, UnitWork, Work};
