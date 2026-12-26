#![deny(clippy::print_stdout, clippy::print_stderr)]

mod added_lines;
mod assignment;
mod before_after;
mod call_failures;
mod calls;
mod change;
mod check_reruns;
mod command;
mod comparison;
mod cost;
mod count;
mod detectors;
mod draft;
mod empty_inputs;
mod events;
mod everyday;
mod figures;
mod finding_text;
mod fix;
mod friction;
mod given;
mod jobs_directory;
mod judged;
mod lanes_spent;
mod looks;
mod machine_spent;
mod measured;
mod offered;
mod offered_commands;
mod offers;
mod opened;
mod opened_offers;
mod owners;
mod past;
mod phrases;
mod picked;
mod queued;
mod read_together;
mod repo_pieces;
mod review_findings;
mod sample;
mod script_work;
mod sent_back;
mod shared_fixes;
mod sightings;
mod sleep_poll;
mod spent;
mod spent_command;
mod spent_jobs;
mod spent_trend;
mod state_lookups;
mod subcommands;
mod telling;
mod unit_work;
mod waited;

pub use crate::added_lines::{ADDED_LINES_FORMAT, AddedLine, added_lines};
pub use crate::assignment::AssignmentFiles;
pub use crate::before_after::{Effect, Effected, before_after, effect};
pub use crate::call_failures::WorkedNext;
pub use crate::calls::{Call, Calls, Session, SessionCalls, StateLog};
pub use crate::change::{Change, HadIt, Verdict};
pub use crate::check_reruns::{
    After, CHECK_RERUN_UNCHANGED, CheckRerun, CheckReruns, RerunTotal, RunsNotJudged,
};
pub use crate::command::{assignment_files, assignment_files_arg, register, register_naming};
pub use crate::comparison::{
    Asked, Comparison, Period, Side, SideOf, Sides, ToolName, ToolRead, ToolSide, ToolVerdict,
};
pub use crate::cost::{Cost, CountedIn, EACH_CALL, FailedCheck, LONGEST_CALL, Pattern};
pub use crate::count::{Counted, FrictionName, NoFrictionName};
pub use crate::detectors::{ASSIGNMENT_REREAD, DETECTORS, Detector, Finds};
pub use crate::draft::{Draft, MAX_DRAFTED_EXAMPLES};
pub use crate::empty_inputs::{EmptyInput, GatherUnit};
pub use crate::events::{READ_EVENTS, READ_SPANS, ReadEvent, ReadSpan, Writer};
pub use crate::figures::FIGURES;
pub use crate::fix::{Fix, InSessions, MARK, Refused, Remedy, Written, names_of_the_draft};
pub use crate::friction::{
    Detour, Example, Friction, FrictionList, InSession, Kind, MAX_EXAMPLES, friction,
    friction_and_the_everyday,
};
pub use crate::given::{ArmsGiven, Fingerprints, SessionsGiven};
pub use crate::judged::{Coverage, NotJudged, Reason, UnjudgedSession};
pub use crate::lanes_spent::{
    IDLE_FLOOR_MS, Idle, IdleBesideWork, LaneParts, LaneSpent, LanesSpent, QueuedUnit, lanes_spent,
};
pub use crate::looks::{LookedInOn, LookedWith};
pub use crate::machine_spent::{
    JobMemory, LanesRan, MachineMemory, MachineSpent, SlotWaits, Waits, WaitsForRoom, machine_spent,
};
pub use crate::measured::Measured;
pub use crate::offered::{OfferKind, OfferUse, OfferedReport};
pub use crate::offered_commands::{OFFERED_COMMAND_IN_SHELL, OfferedCommandUse};
pub use crate::offers::{LoggedSession, NamedCommand, Offer, Offered};
pub use crate::opened::{ByGroup, CallResult, InGroup, Opened, Picked};
pub use crate::opened_offers::{OfferedToOpened, PieceUse, Standing};
pub use crate::owners::{OwnerJobUse, OwnerSessions, OwnerToolUse};
pub use crate::past::Past;
pub use crate::read_together::{
    FEWEST_SESSIONS_FOR_ANY_GROUP, FEWEST_SESSIONS_OF_A_GROUP, FileOfAGroup, Group, ReadIn,
    ReadTogether, read_together,
};
pub use crate::repo_pieces::{Piece, PieceKind};
pub use crate::review_findings::{
    MIN_SHARE_OF_WORDS_IN_COMMON, MIN_UNITS_TO_RECUR, ReviewFinding, ReviewFindings,
    review_findings,
};
pub use crate::sample::{MAX_SAMPLED_SESSIONS, Sample};
pub use crate::sent_back::{GateFailure, SentBack, SentBackExample, sent_back};
pub use crate::shared_fixes::{
    Carried, LINES_IN_WORDS, MIN_SHARED_LINES, SharedFix, SharedFixes, shared_by, shared_fixes,
};
pub use crate::spent::{AttemptSpent, Part, Parts, StillRunning, UnitSpent, unit_spent};
pub use crate::spent_jobs::{
    JobRun, JobsSpent, RankedBy, UnitJobsSpent, UnitsSpent, Used, Work, WorkSpent, job_runs,
    jobs_spent, units_spent,
};
pub use crate::spent_trend::{
    Both, CheckOfAChange, CheckRuns, CheckTrend, FullCheck, LastHour, MIN_WHOLE_RUNS, PeriodTrend,
    RunsPerChange, Trend, trend,
};
pub use crate::state_lookups::{NeverEdited, OnSubject, STATE_LOOKUP, StateLookups, Subject};
pub use crate::unit_work::{Checkout, NamedUnit, Unread, is_in_flight};
