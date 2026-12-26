#![deny(clippy::print_stdout, clippy::print_stderr)]

mod background;
mod base_since;
mod behind;
mod body;
mod branch;
mod brought_in;
mod change;
mod discussion;
mod done;
mod failed;
mod halfway;
mod headings;
mod held;
mod host;
mod issue;
mod judged;
mod last_shown;
mod left;
mod machine_paths;
mod merging;
mod news;
mod opened;
mod reading;
mod resumed;
mod rules;
mod text;
mod verb;
mod verbs;
mod waiting;

pub use crate::background::{IssueBehind, MergedToo};
pub use crate::base_since::{BaseSince, Landed};
pub use crate::behind::{Behind, MergeTheBase, Touched};
pub use crate::body::{CHECKED_ENDS, CHECKED_STARTS, LEFT_ENDS, LEFT_STARTS};
pub use crate::brought_in::{BaseTold, MergedBy};
pub use crate::change::moved_on::{Files, MovedOn, OfDescription};
pub use crate::change::{
    AddedCommit, Branch, Change, ChangeCheck, ChangedFile, Check, Finding, HowChanged, Named,
    NoneOfItsOwn, OwnChecks,
};
pub use crate::discussion::How;
pub use crate::done::{Done, DoneLine, Every, Fate, Part};
pub use crate::failed::elsewhere::{
    OnBase, OnPullRequest, OtherPullRequests, Ran, Which as WhichCommit,
};
pub use crate::failed::here::{Outcome, RunHere};
pub use crate::failed::rerun::{EarlierRerun, NotStarted, Rerun};
pub use crate::failed::{FailedCheck, FailedChecks, Verdict, failed};
pub use crate::halfway::{Kind, LeftHalfway, LeftOne, OfUnits, STOPPED_AFTER, Stands};
pub use crate::host::{BranchShown, Described, MergedHere, RulesHere, merge_here};
pub use crate::issue::link::Asked;
pub use crate::issue::shown::{IssueShown, Linked, Links, Words};
pub use crate::issue::tried::Tries;
pub use crate::issue::tried::branches::{Branches, LeftBranch};
pub use crate::issue::tried::pull_requests::{ClosedUnmerged, LastWords, MergedOne, PullRequests};
pub use crate::issue::tried::units::{Noted, UnitTried};
pub use crate::judged::{LeftOut, Line, Shown, Turn, Way};
pub use crate::left::{LeftNotes, Note};
pub use crate::merging::{MergeOutcome, Merging, Which, merge};
pub use crate::news::{PULL_REQUEST_NEWS, tells_of_its_pull_request};
pub use crate::opened::{Draft, Opened, Section};
pub use crate::reading::MOST_PAGES;
pub use crate::resumed::{Resumed, Resuming, resumed};
pub use crate::rules::files::{Contributing, Template};
pub use crate::rules::release_notes::{AlsoTouched, ReleaseNotes};
pub use crate::rules::titles::{TitleForm, Titles, WithForm};
pub use crate::rules::{Known, MergeMethod, Requires, Rules, RulesLine, Share, SignOff};
pub use crate::verb::{
    Choices, NAME, register, register_merging, register_merging_with, register_with, tool,
    tool_merging, tool_merging_with, tool_with,
};
pub use crate::verbs::answer::{Answered, NotAsked};
pub use crate::verbs::base::{base_undone, bring_in_base};
pub use crate::verbs::behind::behind;
pub use crate::verbs::change::change;
pub use crate::verbs::done::{done, every_merged};
pub use crate::verbs::issue::issue;
pub use crate::verbs::later::{Left, NoteAsk, NoteDid, later};
pub use crate::verbs::left::left;
pub use crate::verbs::open::opened;
pub use crate::verbs::remarks::{Comment, MadeIn, OpenRemark, OpenRemarks, remarks};
pub use crate::verbs::resume::NOT_PICKED_UP_EXIT;
pub use crate::verbs::rules::rules;
pub use crate::verbs::show::shown;
pub use crate::verbs::wait::TIME_OVER_EXIT;
pub use crate::waiting::{Ended, Thing, Wait, Waited, What, waited};
