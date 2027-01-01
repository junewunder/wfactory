#![deny(clippy::print_stdout, clippy::print_stderr)]

mod add_unit;
mod allowance;
mod already_passed;
mod answer_parts;
mod ask_owner;
mod asked_review;
mod at_down;
mod attached_pictures;
mod attempt_steps;
mod base_commits;
mod base_merge;
mod base_on_remote;
mod began;
mod being_checked;
mod blame;
pub mod branch_rules;
mod brings_back;
mod brought;
mod build;
mod cache_entry;
mod call_refused;
mod check;
mod check_again;
mod check_answer;
mod check_by_eye;
mod check_fix;
mod check_reports;
mod check_wait;
mod checks_ran;
mod claim_confirm;
mod claim_hold;
mod claim_part;
mod claim_request;
mod claude;
mod claude_calls;
mod clean;
mod clock;
mod closed_issues;
mod codex;
mod codex_hooks;
mod command;
mod commit_title;
mod company;
mod contribution;
mod deciding_files;
mod dev_ports;
mod dev_server;
mod divergence;
mod draft_close;
mod each_package;
mod earlier_branch;
mod early_failure;
mod ending;
mod entries;
mod env_files;
mod error;
mod failed_at;
mod failed_before;
mod failed_check_steps;
mod failing_keepers;
mod fence;
mod files_copy;
mod files_here;
mod findings;
mod finished_check;
mod fixes_asked;
mod forge;
mod forgotten;
mod fork;
mod from_the_checkout;
mod further_findings;
mod gather;
mod gh_log;
mod git;
mod github;
mod github_ask;
mod github_repository;
mod give_back;
mod hand_hold;
mod hand_off;
mod hand_over;
mod home_paths;
mod how_it_goes;
mod idle_log;
mod ignored_files;
mod in_flight_sessions;
pub mod issue_comments;
mod issue_queue;
mod issue_titles;
mod issues;
mod its_pull_request;
mod job_log;
mod journal;
mod keeper;
mod kept_input;
mod kept_out;
mod kept_texts;
mod keyed;
mod labels_from;
mod land;
mod landed_change;
mod lander;
mod lander_of;
mod landing_watch;
mod latest_call;
mod latest_checks;
mod left_behind;
mod left_out;
mod left_to_ci;
mod listed_targets;
mod look_outside;
mod looks;
mod lost_tools;
mod measure;
mod merge_ended;
mod merged_outside;
mod missing_check_program;
mod missing_program;
mod name_pattern;
mod named_issues;
mod needed_checks;
mod numbered;
mod observe;
mod old_outputs;
mod old_spelling;
mod on_no_branch;
mod open_failure;
mod outage;
mod overload_watch;
mod own_jobs;
mod owner;
mod owner_calls;
mod owner_check;
mod person_command;
mod persons_trees;
mod picture_links;
mod pictures;
mod places;
mod plan_try;
mod posts_status;
mod preview;
mod pull_request;
mod pull_requests_merged_since;
mod pull_requests_of_commits;
mod question_defaults;
mod ready_first;
mod recorded;
mod red_at_base;
mod references;
mod remarks;
mod remarks_heard;
mod remote_branches;
mod repair_again;
mod repair_note;
mod resolver;
mod restart;
mod review;
mod review_findings;
mod reviewed_before;
mod roles;
mod run;
mod run_times;
mod scope;
mod script;
mod sent_back;
mod server_readiness;
mod session;
mod session_build;
mod session_entries;
mod session_jobs;
mod session_time;
mod sessions_ran;
mod settle;
mod settle_command;
mod shown_output;
mod sign_in;
mod since_its_pass;
mod since_pass;
mod slow_manager;
mod stack_check;
mod stack_lander;
mod stack_toolchain;
mod stale_lock;
mod start;
mod steps_taken;
mod still_held;
mod submit;
mod t3;
mod take;
mod taken_by;
mod taken_in;
mod tests_ran;
mod text_as_of;
mod threads_shown;
mod told;
mod tools;
mod touches_everything;
mod tree_asked;
mod tree_at_start;
mod trees;
mod tries;
mod unapproved;
mod under_stacks;
mod undo;
mod unfinished_checks;
mod unit_of_commit;
mod unit_refs;
mod unit_time;
mod units_branches;
mod unlanded;
mod unread;
mod unsteady;
mod usage;
mod verified;
mod visibility;
mod wait;
mod wait_on;
mod wanted_calls;
mod wanted_members;
mod what_else;
mod what_failed;
mod words;
mod work;
mod work_start;
mod workspace;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use jiff::SignedDuration;
use os::Os;
use store::Store;
use tracker::{CandidateId, Claim, Unit, UnitId};

pub use crate::add_unit::LANDING_FILES_NO_UNITS;
pub use crate::allowance::{AllowanceUsedUp, CachedInput, MaxTokens, SessionsUsedUp};
pub use crate::already_passed::{
    EarlierPass, JudgedOwnerCheck, StackChecks, judged_owner_checks, passed_before,
};
pub use crate::answer_parts::{AnswerPart, ToolAnswer};
pub use crate::ask_owner::{
    ANSWERS_HEARD, NEEDS_WITHOUT_WORDS, OwnerQuestion, SETTLED_WITHOUT_THE_OWNER, answer_in_words,
    ask_owner, past_answers, with_answers,
};
pub use crate::asked_review::{
    AskedReview, HandedIn, ReviewAsked, ReviewNow, ReviewReader, ReviewerOffer, hand_in_review,
};
pub use crate::at_down::{AtDown, UnitAtDown, units_at_down};
pub use crate::attached_pictures::{
    ATTACH_PICTURE_COMMAND, ATTACHED_PICTURES_DIR, ATTACHED_PICTURES_KEPT_FOR, AttachedPicture,
    PictureToAttach, TakenWhen,
};
pub use crate::attempt_steps::{
    AttemptStep, StepKind, StepOutput, last_attempt_steps, last_failed_check,
};
pub use crate::base_commits::{
    BASE_COMMIT_BODY_CHARS, BASE_COMMIT_SUBJECT_CHARS, BASE_COMMITS_IN_ALL, BASE_COMMITS_PER_FILE,
    BaseCommit, BaseCommits,
};
pub use crate::base_merge::{
    BaseBroughtIn, BaseMerge, BaseMergeError, BaseUndone, BroughtIn, GoneName, LeftFile, LookAt,
    SettledFile, Side,
};
pub use crate::base_on_remote::BaseOnRemote;
pub use crate::being_checked::{
    BEING_CHECKED_FOR, BEING_CHECKED_REFS, LEFT_TO_ITS_LANE, SAID_AGAIN_EVERY, SETTLES_CONFLICTS,
    STACK_LANDER_RUNS_REFS, stack_lander_runs,
};
pub use crate::brings_back::{LET_THROUGH_REFS, OWN_WORK_DIR};
pub use crate::brought::{
    BROUGHT_REFS, NotBrought, commits_to_bring, let_go_of_brought, refuse_what_the_unit_cannot_take,
};
pub use crate::build::{
    BUILD_STEP, BUILDER_LOST, Build, Built, BuiltEntry, CAME_BACK_UNDER_ANOTHER_KEY, Keeps,
    PLACE_STEP, Placed, TREE_REMADE, step_writing, waits_for_builder,
};
pub use crate::cache_entry::waits_for_cache_entry;
pub use crate::call_refused::{
    CallRefused, GH_REFUSED_IN_A_TRIAL, RUNS_FOR_GH_IN_A_TRIAL, SSH_REFUSED_IN_A_TRIAL,
};
pub use crate::check::{
    CHECK_STEP, COULD_NOT_RUN, Check, Checked, FailureNames, Findings, Judged, MAY_CHANGE_CHECK,
    MayChange, NO_CHECKS, NOT_AT_CANDIDATE, RedAtBase, RunCheck, Verdict, WhenRedAtBase,
    output_tail, outside_what_it_may_change, verdict_of,
};
pub use crate::check_again::{
    CHECK_PAUSE_STEP, DEFAULT_CHECKS_RUN_AGAIN, FIRST_CHECK_PAUSE, LONGEST_CHECK_PAUSE,
    check_pause_after, no_verdict_in,
};
pub use crate::check_answer::{CheckAnswer, check_asked_for};
pub use crate::check_by_eye::{
    AnswerByEye, CheckByEye, NeededByEye, SAW_COMMAND, SaidByAPerson, SeenOnTheseFiles,
    WhatToLookAt,
};
pub use crate::check_fix::{ChangedByFix, CheckFix};
pub use crate::check_wait::SharedRun;
pub use crate::checks_ran::{CheckRan, RanAs, checks_ran};
pub use crate::claim_hold::{
    CLAIM_HOLD_DIR, ClaimHold, ClaimHolds, ClaimsHeld, LAST_LOOK_TAKES, OutsideHours,
    THE_MOVE_TAKES, claim_holds, claims_last_held_at,
};
pub use crate::claim_part::{ClaimStands, without_the_claim};
pub use crate::claim_request::{
    ANSWER_WITHIN, AskedHolder, SILENT_FOR, Sign, SignKind, ask_holder,
};
pub use crate::claude::{
    AnswerTold, BASH_COMMAND_CHARS, CLAUDE_SIGN_IN_ENV, CONFIG_DIR_VAR, ClaudeCode, KeptAnswer,
    KeptCall, KeptTranscript, LIMIT_PHRASES, LIMIT_WORDS_CHARS, PROJECTS_DIR, PermissionMode,
    READ_TOOLS, TOOL_INPUT_CHARS, TRANSCRIPT_EXTENSION, default_projects_dir,
    latest_stream_json_call, limit_ended_by, mcp_config, parse_kept_transcript, parse_stream_json,
    project_dir_name, rate_limits_of, transcript_files,
};
pub use crate::claude_calls::{
    AboutSubagent, SubagentFile, SubagentFiles, SubagentTranscript, SubagentTranscripts,
    about_subagent, subagent_files, subagent_transcripts,
};
pub use crate::clean::{Clean, Cleared, InTheWay, Left, Stays, WouldGo};
pub use crate::clock::{Clock, OnSleep, SavedClock, SharedClock, Stopwatch, VirtualClock};
pub use crate::closed_issues::{ClosedBy, FoundClosed};
pub use crate::codex::{CODEX_SERVER_ENV, Codex, needs_own_tmpdir, prompt_for_worker};
pub use crate::codex_hooks::CODEX_HOOK_EVENTS;
pub use crate::command::{HowItRan, Ran, Run};
pub use crate::company::{
    A_SETTLING_IS_WAITED_FOR, COMPANY_WAIT_FILE, LoneChange, WaitsForCompany, WaitsForSettling,
    branch_is_broken, company_may_come, landing_limit, waits_for_company, waits_for_settling,
};
pub use crate::contribution::{Contribution, TakenUp};
pub use crate::deciding_files::DecidingFiles;
pub use crate::dev_ports::{DevServerPort, HeldPort};
pub use crate::dev_server::{
    DEV_COMMAND, DevServer, DevServerListed, DevServerNow, DevServerRun, DevServers, HowItWent,
    RunningDevServer, StartedDevServer, StopAsked, StoppedDevServer, WaitsForTheEnd,
    dev_server_of_tag,
};
pub use crate::each_package::{
    DIRECTORY_PLACE, EachPackage, PACKAGE_PLACE, PackagesUnread, has_a_place,
    is_the_word_with_its_places_filled,
};
pub use crate::earlier_branch::{
    BranchStands, CommitSeen, EarlierBranch, ForcedPush, LocalBranch, NotPickedUp, PickedUp,
    UnitOfBranch, WhoseCommits,
};
pub use crate::entries::{
    ASSEMBLING_DIR, BUILDS_DIR, DEFAULT_BUILDS_KEPT_UNUSED, ENTRIES_DIR, Entries, EntryRow,
    FILES_DIR, KeptFile, LOCKS_DIR, MANIFEST, Manifest, Pruned, SCRATCH_DIR, Taken, take_entry,
};
pub use crate::env_files::secrets_near;
pub use crate::error::Error;
pub use crate::failed_at::{FailedAt, failed_at};
pub use crate::failed_before::{
    BeforeAsk, BeforeRun, BeforeTheChange, FailedBefore, NotRead, Unread,
};
pub use crate::failed_check_steps::{FailedCheckStep, failed_check_steps};
pub use crate::failing_keepers::{
    FailingKeeper, KEEPER_RESTARTS_THAT_SHOW_A_FAILURE, KEEPER_RUNS_WELL_AFTER, failing_keepers,
};
pub use crate::fence::{
    CLAIM_BY_TRAILER, CLAIM_TRAILER, Closing, ClosingFrom, Drafts, FENCE_ROUNDS, Looked,
    YOUNG_CLAIM, age_in_words, closes_line, held_elsewhere,
};
pub use crate::files_copy::{
    CHECK_COPIES_DIR, CopiedFor, CopyAsk, CopyRun, FilesCopies, FilesCopy, FilesToCopy,
    OWNER_COPIES_DIR, TRIALS_DIR, TrialTree, UNIT_COPIES_DIR,
};
pub use crate::findings::{Finding, FindingKind, STILL_OPEN, as_one_list};
pub use crate::finished_check::{FinishedCheck, GATE_TAKES_THIS_PASS, Reuse};
pub use crate::fixes_asked::{FixAsked, fixes_asked};
pub use crate::forge::Forge;
pub use crate::forgotten::{FORGOTTEN_DIR, Forgetting, Forgotten, forgotten_on_request};
pub use crate::further_findings::FurtherFindings;
pub use crate::gather::{
    GATHER_NAME_RULE, GATHERED_DIR, Gathered, IGNORES_ITSELF_AND_ALL_IT_HOLDS, gathered_dir,
    read_first_section,
};
pub use crate::git::{
    AUTHOR, Commits, GIT_PROTOCOLS_ENV, Git, ToolError, WFS_OWN_GIT, held_by_another_git,
};
pub use crate::github::{
    Backoff, FIRST_WAIT, GITHUB_FILE, GITHUB_FILE_ENV, GITHUB_JOB, GITHUB_SIGN_IN_EXIT,
    GithubCalls, LONGEST_WAIT, PATIENCE, REFUSALS_FORGOTTEN_AFTER, Refused, github_file,
    read_github, refused_for_rate_limit, run_github_job, share_github_file,
};
pub use crate::github_ask::{GithubAsk, ListedBy, WhichListed};
pub use crate::github_repository::{github_repositories, github_repository};
pub use crate::give_back::{give_back_builds, give_back_builds_for_room};
pub use crate::hand_hold::{HeldByHand, go_on, hold_by_hand};
pub use crate::hand_off::HandedOff;
pub use crate::hand_over::{HANDED_OVER_STATUS, HandedOver, StackLanderSeen, hand_over};
pub use crate::home_paths::{holds_home_path, holds_home_path_in_question};
pub use crate::how_it_goes::{HowItGoes, LastPrinted, ProcessorTime};
pub use crate::in_flight_sessions::{
    RunsAt, SessionInFlight, count_sessions_running, sessions_in_flight,
};
pub use crate::issue_queue::{
    HoldsFn, IssueHold, IssueListing, IssueQueue, ListedIssues, OpenPullRequest, TITLE_LEFT_OUT,
    TITLE_UNKNOWN, in_lane_order, is_read_past_the_listing, issue_order, places_in_line,
};
pub use crate::issues::{
    Assignee, BRANCH_HELD_ELSEWHERE_EVENT, FRESH_ISSUES_ENV, GITHUB_KEY_PREFIX,
    HELD_ELSEWHERE_EVENT, HELD_ELSEWHERE_RELOOK, ISSUE_COMMAND_LIMIT, ISSUE_FIELDS,
    ISSUE_LIST_LIMIT, ISSUE_PAGES_LIMIT, ISSUE_TAKEN_EVENT, Issue, IssueLabel, IssueRef, Issues,
    Listing, issue_in_output, issue_key, issue_of_key, parse_issue,
};
pub use crate::its_pull_request::{ItsPullRequest, PullRequestStands, its_pull_request};
pub use crate::job_log::failures_in_job;
pub use crate::journal::{BUILD_NOT_NAMED, ONLY_MAY_RUN_DIFFERS};
pub use crate::keeper::{
    CONFLICT_TAG, DIES_FAST_WITHIN, FAST_DEATHS_TO_LEAVE_DOWN, FileBuild, KEEPER_ACTOR, Keeper,
    Kept, LANDER_SEAT, LEFT_BY_A_FAILED_ROUND, LEFT_BY_AN_EARLIER_LANDER, Launch, Member,
    MemberTag, STACK_GATE_TAG, STOPPED_AT_STOP_TIME, is_stack_named_tests_job,
    lanes_left_from_before_the_move, member_started_at, stack_gate_job_tag, stack_gate_tag,
    stack_named_tests_job_tag, unit_scopes_to_land,
};
pub use crate::kept_out::{
    HookedCall, LIST_SETTING, ListedWords, ToHide, a_call_without_listed_words,
    a_reason_without_listed_words, hides_in_the_log_what_is_listed_for, listed_words,
    listed_words_but_for_addresses, listed_words_of_each, to_hide_in_the_log,
};
pub use crate::kept_texts::{KEPT_TEXTS_FILE, KeptText, KeptTexts};
pub use crate::keyed::{
    BUILD_KEY_ENCODING, HOME_PREFIX, KEY_ENCODING, KEYED_DIR, KEYED_TREE, Keyed, TREE_LOCK,
    TREE_MADE_FOR,
};
pub use crate::labels_from::{EDITED_AFTER_APPROVAL, LabelsFrom, WAITS_FOR_AN_APPROVER};
pub use crate::land::{LAND_ROUNDS, Landed, MOVED_WITHOUT_LANDING_CHECK, Refusal};
pub use crate::landed_change::landed_heads;
pub use crate::lander::{
    Desk, Entry, LANDER_HOLDER, Lander, LanderSettled, Landing, land_queue, nothing_on_its_way,
    nothing_to_land, serial,
};
pub use crate::lander_of::LanderOf;
pub use crate::landing_watch::{base_last_moved, last_landing_of_any};
pub use crate::latest_call::{INPUT_START_CHARS, LatestCall, STREAM_END_BYTES, start_of_input};
pub use crate::left_out::{
    AddedBy, BY_A_RESOLVER, FunctionLeftOut, LEFT_OUT_OF_MERGES, LeftOut, LeftOutUnread,
    LineLeftOut, LinesLeftOut, MergeSide, MergeToRead, SettledBefore, settled_by_resolvers,
};
pub use crate::left_to_ci::{LeftToCi, OfCi};
pub use crate::listed_targets::{
    ListedTargets, NoTarget, Rule as TargetRule, TARGET_PLACE, TargetsOf, has_a_place_for_a_target,
};
pub use crate::look_outside::{FoundOutside, LookOutside, LookedForLanding};
pub use crate::looks::{FailedLook, LOOKS_FILE, Looks, looks};
pub use crate::lost_tools::{REVIEW_STANDS, SESSION_STANDS, TOOL_SERVER_ENDS};
pub use crate::measure::Measured;
pub use crate::merge_ended::{MergeAsk, MergeEnded};
pub use crate::merged_outside::{LOOKS_FOR_MERGES_EVERY, settle_merged};
pub use crate::missing_check_program::{CHECK_PROGRAMS_STEP, MissingCheckProgram};
pub use crate::missing_program::MISSING_PROGRAMS_FILE;
pub use crate::name_pattern::{BadNamePattern, NamePattern};
pub use crate::named_issues::{NamedIssue, issues_named_in, typed_by_hand};
pub use crate::needed_checks::{
    FilesOfRun, NeededCheck, NeededChecks, OnTheseFiles, OperatorCheck, PATHS_NAMED_PER_CHECK,
    StagedFiles,
};
#[deprecated(note = "use OperatorCheck")]
pub type OwnerCheck = OperatorCheck;
pub use crate::observe::{OBSERVE_STEP, ObservedUnread, last_observed};
pub use crate::old_outputs::cut_old_outputs;
pub use crate::on_no_branch::sessions_work_on_no_branch;
pub use crate::open_failure::RUN_AGAIN_STEP;
pub use crate::outage::{OUTAGE_FILE, github_outage, outage_file, unanswered_in};
pub use crate::own_jobs::{
    HAD_ENDED_BEFORE_ITS_STOP, JOB_RUN_TAG, JobStanding, JobStop, LEFT_TO_OTHERS, ListedJob,
    StartedAs, TOLD_TO_STOP, own_jobs_in_words,
};
pub use crate::owner::{OwnerJobTag, OwnerScope, StoppedOrLeft};
pub use crate::owner_calls::{CallsWanted, OwnersServer, UnitsSpan, UnitsSpans};
pub use crate::owner_check::{
    ALL_NEEDED, AllNeededAsk, AllNeededRun, Became, BeganHere, ChangedFiles, CheckTarget,
    EarlierRun, HoldsBy, NeededWait, OwnerCheckAnswer, OwnerCheckRun, OwnerChecks, RunNotCounted,
    RunOnEarlierFiles, RunToHear, RunsHere,
};
pub use crate::person_command::{
    A_PERSON_ANSWERS_WITHIN, PersonCommand, PersonCommandEnd, PersonCommandStands,
    RUN_BY_PERSON_COMMAND, RUN_BY_PERSON_TOOL, person_command, person_command_ended,
    person_said_no, person_said_yes,
};
pub use crate::persons_trees::{MadeTree, NewTree, PersonsTrees, Prepared, TreeRefused};
pub use crate::pictures::{
    Download, NotKept, PICTURE_BYTES_AT_MOST, PICTURES_AT_MOST, PICTURES_DIR, PICTURES_LEFT_OUT,
    PICTURES_STEP, keep_picture, picture_link,
};
pub use crate::places::{PATH_OUTSIDE_THE_CHECKOUT, Places};
pub use crate::plan_try::{PLAN_TRY_EVERY, PlanTry};
pub use crate::preview::{
    Fate, LANDING_PREVIEW_PANICKED, PREVIEW_CHANGES_NOTHING, PREVIEW_PANICKED, Preview, PutBack,
    preview,
};
pub use crate::pull_request::{
    AFTER_REVIEW_PAUSE, AFTER_REVIEW_TRIES, BASE_SYNC_STEP, BaseMoved, CONFLICT_FINDINGS,
    CONFLICT_ROUNDS, DEFAULT_GH_LIMIT, DEFAULT_GH_PROGRAM, FAILED_BEFORE_FINDINGS, FIX_HEADING,
    FailedCheck, FixGate, GateOrWhyNone, Gh, MERGED_WITHOUT_COMMIT, MOVED_BASE_ROUNDS, MergeMethod,
    MergedFiles, Merges, OWNER_PR_PROBE, Opened, PR_ARG_SHAPE, PR_FIELDS, PR_PROBE, PR_REFS,
    PULL_REQUEST_COMMENT_STEP, PULL_REQUEST_FINDINGS_STEP, PULL_REQUEST_PUSH_STEP,
    PUSH_CONFLICT_FINDINGS, PrSaid, PullRequest, RED_AT_BASE_COMMENT, REFUSED_FIX_FINDINGS,
    STACK_FINDINGS, STACK_LANDER_PR_PROBE, STALE_HEAD_PAUSE, UNDECIDED_MERGE_TRIES, Viewed,
    ask_github, base_kept_moving, failed_on_each_moved_base, parse_pr_arg, pr_arg, pr_asker,
    pr_ref, pr_said, pull_request_probes, still_reports_earlier_head, unit_of_pr_arg,
};
pub use crate::pull_request::{IN_A_STACK_STEP, MERGED_ALREADY_STEP, PULL_REQUEST_MERGE_STEP};
pub use crate::pull_requests_merged_since::{
    CommitOfPullRequest, MergedPullRequest, MergedSince, pull_requests_merged_since,
};
pub use crate::pull_requests_of_commits::{
    MadeFrom, PullRequestOfCommit, pull_requests_of_commits,
};
pub use crate::ready_first::{
    NotReady, READY_LIMIT, READY_LIMIT_AT_MOST, Readiness, Remedy, TellsReady, WhatToDo,
};
pub use crate::recorded::{NotSure, WhyNotSure};
pub use crate::references::{Reference, Repository, without_scheme};
pub use crate::remarks::{
    Remark, RemarkAuthor, RemarkPlace, RemarkThread, Remarks, remarks, remarks_of,
};
pub use crate::remarks_heard::{
    REMARKS_HEARD_REFS, REMARKS_HEARD_STEP, REMARKS_QUIET_FOR, REMARKS_STEP, WFS_COMMENT_OPENS,
};
pub use crate::remote_branches::{
    BranchKept, DeletedBranches, Leftover, Leftovers, RemoteBranches,
};
pub use crate::repair_again::{
    AFTER_A_LOST_REPAIR, REPAIR_PAUSE_STEP, REPAIRS_ASKED_AGAIN, lost_in_words,
};
pub use crate::repair_note::{
    NotedForRepair, REPAIR_NOTES_STEP, RepairDue, check_repair_note, note_for_repair,
};
pub use crate::resolver::{RESOLVE_STEP, ResolveFn, Resolver};
pub use crate::restart::{Restarts, Returned, members_to_restart};
pub use crate::review::{
    AnotherApproach, DIFF_IN_PROMPT_MAX, NOT_AT_THE_CANDIDATE, REVIEW_DIFF, REVIEW_FOOTER,
    REVIEW_STEP, REVIEW_TOOLS_FOOTER, REVIEWS_DIR, ReviewAsk, ReviewChoice, ReviewEnded, Reviewed,
    Reviewer, change_section, log_review_ended, review_prompt,
};
pub use crate::review_findings::{
    ClaimKind, FINDINGS_TOOL, FindingAnswer, FindingClaim, FindingStands, FoundInReview,
    LastAnswer, ReviewFinding, SETTLE_FINDING, SessionsClaim, findings_in_words, settle_finding,
};
pub use crate::reviewed_before::{FixRound, SINCE_REVIEW_DIFF};
pub use crate::roles::{AccountRole, May, ROLES_KEPT, Roles};
pub use crate::run::{
    DIVERGED, LEFT_WORK_NOT_COMMITTED, Settle, Settled, run, settle_of, two_builds_at_work,
};
pub use crate::run_times::RunTimes;
pub use crate::scope::{SHARED_SCOPE, Scope, ScopeOf, Scopes, outside_its_scope};
pub use crate::script::Script;
pub use crate::sent_back::{SentBack, SentBackFor};
pub use crate::server_readiness::{Readiness as ServerReadiness, ReadyWhen};
pub use crate::session::{
    APPS_OWN_ID_IN_A_RESULT, Ask, Candidate, FOOTER, PROMPTS_DIR, PreviousAttempt, ProviderLink,
    SESSION_STEP, Said, SessionEnded, SessionEnv, SessionRef, SessionStart, TOOLS_FOOTER, ToolCall,
    Transcript, WF_ATTEMPT, WF_BASE_OF, WF_EFFECT, WF_PROMPT_FILE, WF_REVIEW,
    WF_STARTED_OUTSIDE_A_UNIT, WF_STATE_DIR, WF_SUBMIT, WF_UNIT, Worker, WorkerChoice,
    fresh_session_id, log_session_ended, prompt_with_footer, prompt_with_tools_footer,
    sent_prompt_path, shell_join, unit_of_sent_prompt,
};
pub use crate::session_build::WrittenBy;
pub use crate::session_entries::{CANNOT_READ_ITS_SESSIONS, SaidOrDid, SessionEntry};
pub use crate::session_jobs::{
    BACKGROUND_WAIT, Began, JobNow, JobOf, JobStart, background_wait, background_wait_then_take,
    how_it_ended, ran_in_words,
};
pub use crate::session_time::{session_past_its_limit, whole_session_limit};
pub use crate::sessions_ran::{Ending, PastSession, sessions_ran};
pub use crate::settle::{JOB_ENDED, with_jobs_ended};
pub use crate::settle_command::{
    CONFLICTS_WAIT_FOR_THE_COMMAND, LONGEST_SETTLE_COMMAND_WAIT, NOT_SETTLED_EXIT, SettleCommand,
    settle_command,
};
pub use crate::sign_in::{GITHUB_HOST, HeldSignIn, SIGN_IN_ENV, WorkerSignIn};
pub use crate::since_its_pass::{PassedOn, SinceItsPass};
pub use crate::since_pass::{SincePass, StackGateRun, judged_stack_gates};
pub use crate::slow_manager::{CLEARS_FAILED_UNITS, says_slow_manager, slow_manager};
pub use crate::stack_check::{
    CannotRun, FIRST_STACK_CHECK_WAIT, LONGEST_STACK_CHECK_WAIT, STACK_CHECK_FILE, StackCheck,
    stack_check,
};
pub use crate::stack_lander::{
    ConflictSettler, Conflicts, DEFAULT_MOST_IGNORED_BYTES, DEFAULT_MOST_STACKED, EarlierPasses,
    FAILED_LOOKS_BORNE, Gated, KEPT_STILL_AT_MOST, KEPT_STILL_DIR, MOST_TRIES_AT_A_CONFLICT,
    QUICK_CHECK_PASSED_ON, SOLVED_CONFLICTS_DIR, STACK_LANDER_CONFLICTS_TREE, STACK_LANDER_DIR,
    STACK_LANDER_STATUS, STACK_LANDER_TREE, Settling, StackGate, StackLanded, StackLander,
    StackRound, ToGate, ToSettle, Turn, fence_around, remove_stack_lander_builds,
};
pub use crate::stack_toolchain::STACK_TOOLCHAIN_FILE;
pub use crate::start::{
    A_STARTED_JOB_RUNS_BESIDE_ITS_LANE, PROGRAM_ENDED, START_STEP, STOPPED_WITH_ITS_RUN, Started,
};
pub use crate::steps_taken::{StepTaken, Waited, WhichAttempt, steps_taken};
pub use crate::still_held::{FollowedWith, HasEnded, JobsOfSession, LeftWaiting, StillRuns};
pub use crate::submit::{Submitted, Submitter, submit, submit_fix, submit_waits};
pub use crate::t3::{
    NotCopied, T3_CLAUDE_DRIVER, T3_HOME_VAR, T3_SESSIONS_TABLE, T3_STORE, ThreadSession,
    sessions_of_threads, thread_calls, threads_attached_to,
};
pub use crate::take::{
    ByKey, LaneKind, QUEUE_KIND, Take, TakeFailed, TakeFn, Took, take_by_key, take_by_key_bringing,
    take_by_key_with_notice,
};
pub use crate::taken_by::{
    CLAUDE_HOLDER_PREFIX, CLAUDE_SESSION_VAR, CODEX_APP, CODEX_HOLDER_PREFIX, CODEX_THREAD_VAR,
    DEFAULT_OWNER_LEASE, Handing, Handover, LAUNCHED_BY_VAR, OWNERS_FOOTER, OutOfReach, Prompted,
    SessionIds, T3_HOLDER_PREFIX, T3_THREAD_VAR, TAKE_TOOL, TakenBy, VARS_THAT_NAME_A_CONVERSATION,
    held_by_a_session, launched_by, prompt_for_owners_session, step_in_flight, unit_with_key,
    units_of_issue_number,
};
pub use crate::tests_ran::{MustRunTests, NO_TEST_RAN, TESTS_NOT_COUNTED, TestsRan};
pub use crate::text_as_of::{PullRequestAsOf, Stood, TextAsOf};
pub use crate::tools::{
    ASK_OWNER_TOOL, CheckRun, CheckRunner, DEFAULT_CHECK_WAIT, DEV_SERVER_TOOL, FAILED_BEFORE_TOOL,
    GITHUB_READ_TOOL, HAND_OVER_TOOL, JOB_TOOL, MAX_CHECK_WAIT, NEEDED_CHECKS_TOOL, NEW_TESTS_TOOL,
    PAST_ANSWERS_TOOL, READ_INPUTS_TOOL, RESTARTED, REVIEW_TOOL, RUN_CHECK_TOOL, Restart, RunAsk,
    SESSION_ACTOR, SESSION_ENDED, SESSION_SUBMITTED, START_JOB_TOOL, SUBMIT_TOOL, SessionScope,
    StartsLater, TOOLS_SERVER, Unanswered, VERIFIED_TOOL, all_served_tools, no_room_within,
    past_its_limit, served_name, session_scope,
};
pub use crate::touches_everything::TouchesEverything;
pub use crate::tree_asked::TreeAsked;
pub use crate::trees::{
    BUILDS_GO_AFTER, BranchTree, BranchTrees, Cleaned, IgnoredPath, ListedTree, MadeAgain,
    SessionInTree, Tree, TreeFate, TreeKept, Trees, TreesOnBranch, listed_trees,
};
pub use crate::tries::{RefusedTry, START_OVER_STEP, Try};
pub use crate::unapproved::{Unapproved, UnapprovedIssue};
pub use crate::under_stacks::{LandedUnchecked, landed_unchecked};
pub use crate::undo::{LaterUnit, NotUndone, Revert, UNDO_REFS, Undoing, Undone, undo, undo_ref};
pub use crate::unfinished_checks::{CheckInTree, UnfinishedChecks};
pub use crate::unit_of_commit::{UnitsOfCommit, units_of_commit};
pub use crate::unit_time::{
    Piece, Stretch, TimedStep, UnitTime, WaitedFor, covers, is_over, timed_steps,
};
pub use crate::units_branches::UnitsBranches;
pub use crate::unlanded::{LANDING_LIMIT, NoCheck, NotOver, Unlanded, not_over, unlanded};
pub use crate::unsteady::{HowOften, UnsteadyTest};
pub use crate::usage::{
    DEFAULT_PAUSE_BELOW, LIMIT_WAIT, LONGEST_OUTAGE_WAIT, LimitHit, Outage, PROVIDER_OUTAGE_ENDED,
    Pause, PauseLevel, Plan, PlanWithLevel, RateLimits, Reading, SIGN_IN_REFUSED_ENDED, SessionRan,
    SignInRefused, USAGE_FILE, USAGE_FILE_ENV, USAGE_LIMIT_ENDED, USAGE_RECHECK, Unserved, Usage,
    Window, WindowName, read_usage, take_limit_hit, take_outage, take_reading, take_served,
    take_sign_in_refused, usage_file, used_percent,
};
pub use crate::verified::{
    AskedAbout, CheckedLine, FailedLine, KeptRun, LoosenedBy, LoosenedLine, NotCheckedLine,
    NotCheckedSince, PARTS_AT_A_STOP, QuotedLine, RanTo, SettledNothing, VERIFIED_PARTS, Verified,
    VerifiedLine, VerifiedPart,
};
pub use crate::wait_on::{LANDING_DOES_NOT_WAIT, WAIT_ON_NOTHING, Wait};
pub use crate::what_else::{WhatElse, what_else_prompt};
pub use crate::what_failed::{
    ReadForASession, names_of_failures, output_of_a_failure, output_of_a_failure_with_each_line,
};
pub use crate::words::{
    GithubRead, LEFT_OUT, NOT_THE_FACTORYS_WORDS, Trusted, WordsFrom, github_read,
};
pub use crate::work::{
    CLAIM_NOT_LIVE, CheckRunTag, HOLD_RETRY_AFTER, HOLD_TRIES, KEEPERS_DIR, LANDERS_DIR, LANES_DIR,
    Mode, NameGuard, Programs, SESSIONS_DIR, SessionCopyTag, SessionJobTag, StepTag, Tidied,
    Watched, attempt_of_job, claimable_through, end_waits_left_open, ended_by_its_silence_limit,
    expected_length, expected_length_under, expire_claims_of_gone_holders, expire_lapsed,
    finishes_waits, hold_keeper, hold_lander, hold_name, hold_session, hold_stack_lander,
    holder_gone, lander_gone, sees_a_lander, session_is_served, stack_lander_gone, stops_claiming,
    tidy, too_long_kinds, unit_of_ref, usage_pause, work, work_one, work_tree_of,
};
pub use crate::work_start::{
    HeldBy, StartOn, StartRefused, Starting, WorkStart, WorkStarted, a_session_started,
};
pub use crate::workspace::{PreviousRefusal, Rebase, TreesHeld, Workspace, hold_trees};
pub use cache::{entry_of, state_of};
pub use tracker::{
    DEEPEST_END_VALUE_LEVELS, EndValue, HandedValue, LARGEST_END_VALUE_BYTES, ValueMisfit,
    ValueRefused,
};
pub use tracker::{Effort, UnknownEffort};
pub use tracker::{Standing, Stands, Woke};

pub const LANE_ACTOR: &str = "lane";
pub const WORK_DIR: &str = "work";
pub const TREES_LOCK: &str = "trees.lock";
pub const JOBS_DIR: &str = "jobs";
pub const DEFAULT_LEASE_TTL: SignedDuration = SignedDuration::from_mins(30);
pub const DEFAULT_POLL: SignedDuration = SignedDuration::from_secs(1);
pub const DEFAULT_FIRST_POLL: SignedDuration = SignedDuration::from_millis(20);
pub const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_SUBMIT_GRACE: SignedDuration = SignedDuration::from_secs(60);
pub const DEFAULT_GIT_LIMIT: Duration = Duration::from_secs(120);
pub const DEFAULT_EXPECTED: SignedDuration = SignedDuration::from_mins(45);
pub use jobs::{DEFAULT_ROOM_POLL, ROOM_LOG_EVERY};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub root: PathBuf,
    pub remote: String,
    pub branch: String,
    pub fork: Option<String>,
    pub commits: Commits,
}

impl Repo {
    pub fn new(root: impl Into<PathBuf>) -> Repo {
        Repo {
            root: root.into(),
            remote: String::from("origin"),
            branch: String::from("main"),
            fork: None,
            commits: Commits::Wf,
        }
    }

    pub fn own_changes_start(&self, base: &str, commit: &str) -> Result<String, ToolError> {
        self.own_changes_start_with(&git::Git::limited_to(DEFAULT_GIT_LIMIT), base, commit)
    }

    pub(crate) fn own_changes_start_with(
        &self,
        git: &git::Git<'_>,
        base: &str,
        commit: &str,
    ) -> Result<String, ToolError> {
        let tracking = format!("refs/remotes/{}/{}", self.remote, self.branch);
        let tip = git.ran(&self.root, &["rev-parse", "--verify", "--quiet", &tracking])?;
        let upstream = match tip.code {
            Some(0) => tip.stdout.trim(),
            _ => base,
        };
        git.run(&self.root, &["merge-base", upstream, commit])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub holder: String,
    pub lease_ttl: SignedDuration,
    pub poll: SignedDuration,
    pub first_poll: SignedDuration,
    pub submit_command: Vec<String>,
    pub stop_timeout: Duration,
    pub git_limit: Duration,
    pub max_attempts: u32,
    pub max_sessions: Option<u32>,
    pub max_tokens: Option<MaxTokens>,
    pub max_session_time: Option<SignedDuration>,
    pub max_refusals: u32,
    pub max_put_backs: u32,
    pub checks_run_again: u32,
    pub queue_cap: u32,
    pub lands_in_stacks_of: u32,
    pub stacks_unkeyed_checks: bool,
    pub tools_command: Option<Vec<String>>,
    pub session_path: Option<String>,
    pub submit_grace: SignedDuration,
    pub memory_reserve: u64,
    pub slot_limits: std::collections::BTreeMap<String, u32>,
    pub machine_file: Option<PathBuf>,
    pub room_poll: SignedDuration,
    pub labels: tracker::LabelFilter,
    pub run: Option<tracker::RunId>,
    pub expects: BTreeMap<String, SignedDuration>,
    pub usage_file: Option<PathBuf>,
    pub pause_below: u32,
    pub probes: Vec<String>,
    pub gh: Gh,
    pub download: Download,
    pub builds_kept_unused: SignedDuration,
    pub job_outputs_kept: jobs::OutputsKept,
    pub build: os::ThisBuild,
    pub resolvers: Vec<Resolver>,
    pub keeps_worker_choice: bool,
}

impl Settings {
    fn set_session_path(&self, vars: &mut BTreeMap<String, String>) {
        if let Some(path) = &self.session_path {
            vars.insert(String::from("PATH"), path.clone());
        }
    }

    pub fn new(
        holder: impl Into<String>,
        submit_command: Vec<String>,
        build: impl Into<os::ThisBuild>,
        gh: Gh,
    ) -> Settings {
        Settings {
            holder: holder.into(),
            lease_ttl: DEFAULT_LEASE_TTL,
            poll: DEFAULT_POLL,
            first_poll: DEFAULT_FIRST_POLL,
            submit_command,
            stop_timeout: DEFAULT_STOP_TIMEOUT,
            git_limit: DEFAULT_GIT_LIMIT,
            max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
            max_sessions: None,
            max_tokens: None,
            max_session_time: None,
            max_refusals: tracker::DEFAULT_MAX_REFUSALS,
            max_put_backs: tracker::DEFAULT_MAX_PUT_BACKS,
            checks_run_again: DEFAULT_CHECKS_RUN_AGAIN,
            queue_cap: tracker::DEFAULT_QUEUE_CAP,
            lands_in_stacks_of: 1,
            stacks_unkeyed_checks: true,
            tools_command: None,
            session_path: None,
            submit_grace: DEFAULT_SUBMIT_GRACE,
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            slot_limits: Default::default(),
            machine_file: None,
            room_poll: DEFAULT_ROOM_POLL,
            labels: tracker::LabelFilter::default(),
            run: None,
            expects: BTreeMap::new(),
            usage_file: None,
            pause_below: DEFAULT_PAUSE_BELOW,
            probes: Vec::new(),
            gh,
            download: Download::default(),
            builds_kept_unused: DEFAULT_BUILDS_KEPT_UNUSED,
            job_outputs_kept: jobs::DEFAULT_OUTPUTS_KEPT,
            build: build.into(),
            resolvers: Vec::new(),
            keeps_worker_choice: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Between {
    Ran(String),
    NothingDue,
}

pub type NamedWorkers = BTreeMap<String, std::sync::Arc<dyn Worker + Send + Sync>>;

pub struct Setup<'a> {
    pub store: &'a mut Store,
    pub os: &'a dyn Os,
    pub clock: &'a dyn Clock,
    pub worker: &'a dyn Worker,
    pub named_workers: NamedWorkers,
    pub repo: Repo,
    pub state_dir: PathBuf,
    pub settings: Settings,
    pub passed_env: BTreeMap<String, String>,
    pub prepare: Option<Prepare>,
    pub watched: Watched,
    pub between_polls: Option<&'a dyn Fn(&mut Store) -> Between>,
    pub kind: Option<LaneKind>,
    pub taken_by: Option<TakenBy>,
    pub scopes: Option<Scopes>,
}

pub struct PrepareTree<'a> {
    pub checkout: &'a std::path::Path,
    pub tree: &'a std::path::Path,
    pub kept: &'a std::path::Path,
}

pub const KEPT_DIR: &str = "kept";

pub fn kept_dir(state_dir: &std::path::Path, holder: &str) -> PathBuf {
    state_dir.join(KEPT_DIR).join(holder)
}

pub type Prepare = fn(&PrepareTree<'_>) -> Result<(), String>;

pub type Program = fn(&mut Cx<'_>, &Unit) -> Result<Outcome, Stop>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Landed(Landed),
    HandedOff(HandedOff),
    HandedBack {
        why: String,
    },
    Cant {
        why: String,
    },
    Needs {
        question: String,
    },
    Finished {
        note: String,
        value: Option<EndValue>,
    },
    SetAside {
        note: String,
    },
}

impl Outcome {
    pub fn finished(note: impl Into<String>) -> Outcome {
        Outcome::Finished {
            note: note.into(),
            value: None,
        }
    }

    pub fn finished_with<T: serde::Serialize + ?Sized>(
        note: impl Into<String>,
        value: &T,
    ) -> Result<Outcome, ValueRefused> {
        Ok(Outcome::Finished {
            note: note.into(),
            value: Some(EndValue::of(value)?),
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Stop {
    #[error("the claim on this unit was lost")]
    ClaimLost,
    #[error(
        "step {seq} of unit {unit} attempt {attempt}, journaled as effect {effect}, diverged from the journal: the journal has {journal}, the program asked for {program}{hint}"
    )]
    Diverged {
        seq: u32,
        unit: UnitId,
        attempt: u32,
        effect: i64,
        journal: String,
        program: String,
        hint: String,
    },
    #[error(
        "step {seq} was begun by {began_by} and does not replay on wf build {build}, so it is handed back without counting: the journal has {journal}, this wf build asks for {program}. A program that adds a reading takes it with cx.observe_unless_begun_without, and attempts begun without it go on"
    )]
    FromAnotherBuild {
        seq: u32,
        began_by: String,
        build: os::Build,
        journal: String,
        program: String,
    },
    #[error("the operator recalled this unit before it was pushed")]
    Recalled,
    #[error("gathering {name} failed: {why}")]
    GatherFailed {
        name: String,
        why: String,
        cause: tracker::Cause,
    },
    #[error("observing {name} failed: {why}")]
    ObserveFailed { name: String, why: String },
    #[error("preparing the work tree {} failed: {why}", tree.display())]
    PrepareFailed { tree: PathBuf, why: String },
    #[error("no program for kind {kind}")]
    NoProgram { kind: String },
    #[error(transparent)]
    PayloadMisfit(#[from] tracker::PayloadMisfit),
    #[error(transparent)]
    ValueRefused(#[from] ValueRefused),
    #[error(transparent)]
    ValueMisfit(#[from] ValueMisfit),
    #[error("this attempt was called off and does not count: {why}")]
    CalledOff { why: String },
    #[error(transparent)]
    SessionsUsedUp(SessionsUsedUp),
    #[error(transparent)]
    MissingCheckProgram(MissingCheckProgram),
    #[error(transparent)]
    AllowanceUsedUp(AllowanceUsedUp),
    #[error("the unit {on}: its lane let it go, and a lane resumes it when the wait is over")]
    Suspended { on: String },
    #[error("the wait was refused: {why}")]
    WaitRefused { why: String },
    #[error("the child under key {key:?} was refused: {why}")]
    ChildRefused { key: String, why: String },
    #[error("{why}")]
    FenceLost { why: String, cause: tracker::Cause },
    #[error("{why}")]
    FenceLetGo { why: String },
    #[error("{why}")]
    OutsideScope { scope: String, why: String },
    #[error(
        "the preview stops at step {seq} ({kind}), the first step that would do work rather than replay"
    )]
    Previewed {
        seq: u32,
        kind: String,
        journaled: bool,
    },
    #[error(transparent)]
    Broken(Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fence {
    Claim,
    Candidate(CandidateId),
}

impl From<store::Error> for Stop {
    fn from(error: store::Error) -> Stop {
        Stop::Broken(Error::Store(error))
    }
}

impl From<cache::Error> for Stop {
    fn from(error: cache::Error) -> Stop {
        Stop::from(Error::from(error))
    }
}

impl From<Error> for Stop {
    fn from(error: Error) -> Stop {
        match error {
            Error::FenceLost { why } => Stop::FenceLost {
                why,
                cause: ending::EndedBy::ClaimedElsewhere.into(),
            },
            Error::FenceLetGo { why } => Stop::FenceLetGo { why },
            error => Stop::Broken(error),
        }
    }
}

impl Stop {
    fn from_fence(error: tracker::Error) -> Stop {
        match error {
            tracker::Error::Stale { .. } | tracker::Error::NotLanding { .. } => Stop::ClaimLost,
            tracker::Error::CalledOff { why, .. } => Stop::CalledOff { why },
            other => Stop::Broken(Error::Tracker(other)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Personal<T> {
    pub name: &'static str,
    pub default: T,
    pub help: &'static str,
}

impl<T> Personal<T> {
    pub fn variable(&self) -> String {
        format!("WF_PERSONAL_{}", self.name.to_ascii_uppercase())
    }
}

pub struct Cx<'a> {
    gh: Gh,
    store: &'a mut Store,
    os: &'a dyn Os,
    clock: &'a dyn Clock,
    worker: &'a dyn Worker,
    named_workers: &'a NamedWorkers,
    repo: &'a Repo,
    state_dir: &'a PathBuf,
    settings: &'a Settings,
    passed_env: &'a BTreeMap<String, String>,
    prepare: Option<Prepare>,
    taken_by: Option<&'a TakenBy>,
    scopes: Option<&'a Scopes>,
    lander: Option<LanderOf>,
    landing_scope: Option<String>,
    unit: Unit,
    attempt: u32,
    next_seq: u32,
    later_inputs: Vec<gather::LaterInput>,
    reviews_read_what_merges_left_out: bool,
    gates_fixes: Option<pull_request::GatesFixes>,
    runs_again: Option<open_failure::RunsAgain>,
    files_further: Option<further_findings::FilesFurther>,
    moved_base_rounds: u32,
    lost_repairs: Option<Vec<String>>,
    fence: Fence,
    suspended: Option<String>,
    handed_back: Option<crate::journal::HandedBack>,
    endings: ending::Endings,
    gate_never_launched: Option<MissingCheckProgram>,
    used_up: Option<allowance::UsedUp>,
    session_used: Option<(i64, tracker::SessionUsed)>,
    started_gh: BTreeMap<jobs::JobId, Gh>,
    previewing: bool,
    previewed: Option<crate::preview::Reached>,
    kept_begun_input: Option<u32>,
}

impl<'a> Cx<'a> {
    pub fn new(setup: &'a mut Setup<'_>, claim: &Claim) -> Cx<'a> {
        let mut gh = setup.settings.gh.clone();
        if gh.checks_approval_for_text()
            && let Some(queue) = setup.kind.as_ref().and_then(LaneKind::issue_queue)
            && claim.unit.kind == queue.kind
            && let Some(at) = claim.unit.key.as_deref().and_then(issue_of_key)
        {
            gh.approval_for = Some((at, queue.label));
        }
        Cx {
            gh,
            store: &mut *setup.store,
            os: setup.os,
            clock: setup.clock,
            worker: setup.worker,
            named_workers: &setup.named_workers,
            repo: &setup.repo,
            state_dir: &setup.state_dir,
            settings: &setup.settings,
            passed_env: &setup.passed_env,
            prepare: setup.prepare,
            taken_by: setup.taken_by.as_ref(),
            scopes: setup.scopes.as_ref(),
            lander: None,
            landing_scope: None,
            unit: claim.unit.clone(),
            attempt: claim.attempt,
            next_seq: 0,
            later_inputs: Vec::new(),
            reviews_read_what_merges_left_out: false,
            gates_fixes: None,
            runs_again: None,
            files_further: None,
            moved_base_rounds: MOVED_BASE_ROUNDS,
            lost_repairs: None,
            fence: Fence::Claim,
            suspended: None,
            handed_back: None,
            endings: ending::Endings::default(),
            gate_never_launched: None,
            used_up: None,
            session_used: None,
            started_gh: BTreeMap::new(),
            previewing: false,
            previewed: None,
            kept_begun_input: None,
        }
    }

    fn previewing(setup: &'a mut Setup<'_>, claim: &Claim) -> Cx<'a> {
        Cx {
            os: &crate::preview::RefusesEveryChange,
            previewing: true,
            ..Cx::new(setup, claim)
        }
    }

    fn landing(setup: &'a mut Setup<'_>, entry: &Entry, lander: &LanderOf) -> Cx<'a> {
        Cx {
            gh: setup.settings.gh.clone(),
            store: &mut *setup.store,
            os: setup.os,
            clock: setup.clock,
            worker: setup.worker,
            named_workers: &setup.named_workers,
            repo: &setup.repo,
            state_dir: &setup.state_dir,
            settings: &setup.settings,
            passed_env: &setup.passed_env,
            prepare: setup.prepare,
            taken_by: None,
            scopes: setup.scopes.as_ref(),
            lander: Some(lander.clone()),
            landing_scope: entry.scope.clone(),
            unit: entry.unit.clone(),
            attempt: entry.attempt,
            next_seq: entry.steps_from,
            later_inputs: Vec::new(),
            reviews_read_what_merges_left_out: false,
            gates_fixes: None,
            runs_again: None,
            files_further: None,
            moved_base_rounds: MOVED_BASE_ROUNDS,
            lost_repairs: None,
            fence: Fence::Candidate(entry.candidate),
            suspended: None,
            handed_back: None,
            endings: ending::Endings::default(),
            gate_never_launched: None,
            used_up: None,
            session_used: None,
            started_gh: BTreeMap::new(),
            previewing: false,
            previewed: None,
            kept_begun_input: None,
        }
    }

    fn previewing_a_landing(setup: &'a mut Setup<'_>, entry: &Entry, lander: &LanderOf) -> Cx<'a> {
        Cx {
            os: &crate::preview::RefusesEveryChange,
            previewing: true,
            ..Cx::landing(setup, entry, lander)
        }
    }

    fn unless_the_owner_stops_it(&self) -> Result<(), Stop> {
        let conn = self.store.sql()?;
        match self.fence {
            Fence::Candidate(candidate) => {
                let recalled = tracker::fence_candidate(conn, self.unit.id, candidate)
                    .is_ok_and(|unit| unit.state == machines::unit::State::Recalling);
                if recalled {
                    Err(Stop::Recalled)
                } else {
                    Ok(())
                }
            }
            Fence::Claim => {
                match tracker::called_off(conn, self.unit.id, self.attempt).map_err(Error::from)? {
                    Some(why) => Err(Stop::CalledOff { why }),
                    None => Ok(()),
                }
            }
        }
    }

    fn fenced(&self, conn: &rusqlite::Connection) -> Result<Unit, Stop> {
        fenced(self.fence, conn, self.unit.id, self.attempt)
    }

    pub fn unit(&self) -> UnitId {
        self.unit.id
    }

    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    pub fn name_cause(&mut self, name: impl Into<String>) {
        self.endings.name(name.into());
    }

    pub fn add_to_why(&mut self, outcome: Outcome, more: &str) -> Outcome {
        self.endings.add_to_why(outcome, more)
    }

    pub fn issue_people(&self) -> Result<Option<tracker::IssuePeople>, Stop> {
        tracker::issue_people_at(self.store.sql()?, self.unit.id, Some(self.attempt))
            .map_err(|error| Stop::Broken(Error::Tracker(error)))
    }

    pub fn answers(&self) -> Result<Vec<tracker::Answer>, Stop> {
        tracker::answers(self.store.sql()?, self.unit.id)
            .map_err(|error| Stop::Broken(Error::Tracker(error)))
    }

    pub fn pull_requests_beside_claim(&self) -> Result<Vec<tracker::FencePullRequest>, Stop> {
        tracker::pull_requests_beside_claim(self.store.sql()?, self.unit.id)
            .map_err(|error| Stop::Broken(Error::Tracker(error)))
    }

    pub fn personal<T: std::str::FromStr>(&self, setting: Personal<T>) -> Result<T, Stop> {
        let variable = setting.variable();
        let value = self
            .passed_env
            .get(&variable)
            .ok_or_else(|| Stop::GatherFailed {
                name: variable.clone(),
                why: format!(
                    "declare {} with Factory::personal and pass {variable} to the unit's program",
                    setting.name
                ),
                cause: ending::EndedBy::GatherFailed.into(),
            })?;
        value.parse().map_err(|_| Stop::GatherFailed {
            name: variable,
            why: format!("give {} a value of the declared type", setting.name),
            cause: ending::EndedBy::GatherFailed.into(),
        })
    }

    pub fn gh(&self) -> &Gh {
        &self.gh
    }

    pub fn repo(&self) -> &Repo {
        self.repo
    }

    pub fn state_dir(&self) -> &'a std::path::Path {
        self.state_dir
    }

    pub fn store_to_read(&self) -> Result<rusqlite::Connection, store::Error> {
        self.store.read_only()
    }

    fn git(&self) -> git::Git<'_> {
        git::Git::limited_to(self.settings.git_limit)
            .with_commits(&self.repo.commits)
            .in_trees_of(self.store, self.unit.id, self.attempt)
    }

    fn tag(&self, seq: u32) -> String {
        step_tag(self.unit.id, self.attempt, seq)
    }
}

pub fn step_tag(unit: UnitId, attempt: u32, seq: u32) -> String {
    format!("t{unit}.a{attempt}.s{seq}")
}

pub fn work_tree(state_dir: &std::path::Path, unit: UnitId, attempt: u32) -> PathBuf {
    state_dir
        .join(WORK_DIR)
        .join(format!("unit-{unit}-a{attempt}"))
}

pub fn state_dir_of(tree: &std::path::Path) -> Option<&std::path::Path> {
    let (unit, attempt) = work_tree_of(tree.file_name()?.to_str()?)?;
    let state_dir = tree.parent()?.parent()?;
    (work_tree(state_dir, unit, attempt) == tree).then_some(state_dir)
}

fn fenced(
    fence: Fence,
    conn: &rusqlite::Connection,
    unit: UnitId,
    attempt: u32,
) -> Result<Unit, Stop> {
    match fence {
        Fence::Claim => tracker::fence(conn, unit, attempt),
        Fence::Candidate(candidate) => tracker::fence_candidate(conn, unit, candidate),
    }
    .map_err(Stop::from_fence)
}

pub const LANDING_DIR: &str = "landing";

pub fn landing_tree(state_dir: &std::path::Path, unit: UnitId, attempt: u32) -> PathBuf {
    state_dir
        .join(LANDING_DIR)
        .join(format!("unit-{unit}-a{attempt}"))
}

pub const BASE_DIR: &str = "base";

pub fn base_tree(state_dir: &std::path::Path, unit: UnitId, attempt: u32) -> PathBuf {
    state_dir
        .join(BASE_DIR)
        .join(format!("unit-{unit}-a{attempt}"))
}

pub fn unit_branch(store: &Store, unit: UnitId) -> Result<String, Error> {
    Ok(tracker::branch_of(store.sql()?, unit)?)
}

pub const CANDIDATE_REFS: &str = "refs/wf/candidate/";

pub fn candidate_ref(unit: UnitId, attempt: u32) -> String {
    format!("{CANDIDATE_REFS}t{unit}.a{attempt}")
}

pub const START_REFS: &str = "refs/wf/start/";

pub fn start_ref(unit: UnitId) -> String {
    format!("{START_REFS}t{unit}")
}
