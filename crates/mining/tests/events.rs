#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use lane::{Reviewed, Reviewer, Said, ToolCall, Transcript};
use mining::{READ_EVENTS, READ_SPANS, ReadEvent, ReadSpan, StateLog, Writer};
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use strum::IntoEnumIterator;
use tracker::UnitId;

const EVENT_MACROS: &[&str] = &["trace", "debug", "info", "warn", "error", "event"];
const SPAN_MACROS: &[&str] = &[
    "trace_span",
    "debug_span",
    "info_span",
    "warn_span",
    "error_span",
    "span",
];
const DECLARED_IN: &str = "READ_EVENTS in crates/mining/src/events.rs";
const SPANS_DECLARED_IN: &str = "READ_SPANS in crates/mining/src/events.rs";

const NAMES_A_SESSION: &[&str] = &["session", "thread", "owner_session", "subagent"];
const HOLDS_WORDS: &[&str] = &[
    "answer",
    "args",
    "argv",
    "call",
    "command",
    "detail",
    "died",
    "input",
    "instead",
    "job_name",
    "latest_note",
    "note",
    "plan",
    "prompt",
    "question",
    "report",
    "run",
    "targets",
    "text",
    "typed",
];
const HOLD_NO_WORDS_OF_A_SESSION: &[&str] = &[
    "branch_fetch.failed",
    "case.leaks",
    "check.call_not_ended",
    "check.changed_files_unread",
    "check.checkout_tree_unread",
    "check.compared_with_before",
    "check.kept_for_every_session",
    "check.changes_since_its_pass_unread",
    "check.not_compared_with_before",
    "check.other_trees_unread",
    "check.packages_unread",
    "check.readiness_asked",
    "check.readiness_cut_off",
    "check.run_joined",
    "check.run_left_to_others",
    "check.tried_by_owner_session",
    "check.unsteady_tests_unread",
    "conflict.session_ended",
    "copy.made",
    "guard.answered_too_late",
    "guard.kept_silent",
    "guard.refusal",
    "guard.standing",
    "guard.asked_call",
    "guard.watched_call_ended",
    "guide.context_compacted",
    "handover.runs_again",
    "job.looked_in_on",
    "job.stopped_left_by_owner_session",
    "job.taken_over_by_owner_session",
    "job.tmpdir_left",
    "lane.passed_over_for_level",
    "mcp.handed_over",
    "mcp.instructions_too_long",
    "mcp.not_handed_over",
    "mcp.owner_session_ended",
    "mcp.owner_session_named",
    "mcp.owner_session_started",
    "mcp.took_over",
    "opened_session.not_recorded",
    "opened_session.opened",
    "os.supervised_job",
    "owner_session.calls_not_copied",
    "owner_session.calls_not_understood",
    "owner_session.ended",
    "person_command.asked",
    "recap.written",
    "reply.refused",
    "session.asked",
    "session.calls_not_copied",
    "session.calls_not_understood",
    "session.ended",
    "session.forgotten",
    "session.fresh_instead",
    "session.lost_its_tools",
    "targets.examples_left_out",
    "targets.not_listed",
    "together.call",
    "together.move_out",
    "together.shared_change",
    "tool.call_moved",
    "tools.offered",
    "trial.leaks",
];

const HOLD_WORDS_OF_NO_SESSION: &[&str] = &[
    "case.cut",
    "case.opened",
    "claims.hand_hold",
    "job.started_by_program",
    "machine.limit_for_a_while",
    "need.added",
    "need.removed",
    "overlap.hold_switched",
    "run.granted",
    "run.moved_back",
    "run.step_ended",
    "unit.added",
];

const SAY_WHY_IN_WORDS_OF_WF: &[&str] = &[
    "at.not_settled: a planned command whose process is gone may still be shown as planned or running",
    "at.timer_left: it finds its command ended and runs nothing",
    "awake.not_held",
    "awake.not_needed",
    "branch.lander_probe_failed",
    "branch.turn_kept",
    "build.prune_skipped",
    "build.tree_kept",
    "cache.assembled_kept",
    "cache.marker_kept",
    "cache.not_failed",
    "cache.scratch_kept",
    "cache.wanted_not_kept",
    "check.fetch_failed: the checks go on with the default branch as last fetched, and landing fetches it again",
    "check.runs_again",
    "check.starts_not_let_go",
    "check.tree_kept",
    "check.tree_unread",
    "claims.hold",
    "claims.hold_not_ended",
    "claims.hold_not_written",
    "claims.hold_unread",
    "claude.sign_in_unread",
    "clean.kept",
    "cmd.end",
    "company_wait.illegal",
    "company_wait.not_kept",
    "conflict.goes_to_its_lane",
    "conflict.illegal",
    "conflict.left_out_unread",
    "conflict.solution_not_forgotten",
    "conflict.solution_not_kept",
    "contribution.not_closed",
    "copy.files_unread",
    "copy.made_anew",
    "copy.not_removed",
    "copy.tree_kept",
    "dev_server.gone_checkouts_not_told",
    "down.in_flight_unread",
    "down.keeper_not_started",
    "factories_here.not_entered",
    "fence.login_unknown",
    "fence.lost_while_waiting",
    "fence.not_closed",
    "fence.not_confirmed",
    "fence.push_refused",
    "fence.standing_not_told",
    "fence.standing_unread",
    "gather.picture_left_out",
    "git.stale_lock_kept",
    "github.illegal",
    "github.not_recorded",
    "github.unanswered",
    "github.unreadable",
    "github.visibility_not_kept",
    "goals.experiments_unread",
    "goals.list_unread",
    "guard.broke",
    "guard.left_out",
    "guard.not_followed",
    "guard.packs_not_noted",
    "guard.standing_not_kept",
    "guard.standing_unread",
    "guard.refusal_not_kept",
    "guard.refusal_not_taken_back",
    "guard.refusals_unread",
    "guard.request_unread",
    "guard.asked_call_not_kept",
    "guard.watched_call_not_kept",
    "guard.ways_not_noted",
    "guards_watch.not_kept",
    "hook.failed",
    "hook.input_unread",
    "hook.orphans_not_adopted",
    "hook.refusal_not_heard",
    "hook.standing_not_kept",
    "hook.stops_not_counted",
    "hook.tool_heard_not_kept",
    "hook.untold_not_kept",
    "hook.standing_unread",
    "hook.start_line_left_out",
    "hook.warning_not_kept",
    "issue.branch_held_elsewhere",
    "issue.deferred",
    "issue.fence_lost",
    "issue.hold_not_shared",
    "issue.holds_failed",
    "issue.kept_local",
    "issue.label_unverified",
    "issue.prioritized_unread",
    "issue.settled_at_take",
    "issue.state_unread",
    "issue.unverified",
    "issue_news.told_not_kept",
    "issue_news.told_unread",
    "issues.not_shared",
    "issues.titles_not_shared",
    "issues.unapproved_cut_short",
    "issues.writers_unknown",
    "job.folder_wait_unread",
    "job.forget_failed",
    "job.no_builds_given_back",
    "job.outputs_not_cut",
    "job.slot_has_no_limit",
    "job.place_in_line_not_kept",
    "job.read_unrecorded",
    "job.reservation_not_cleared",
    "job.stop_failed",
    "job.stopped_with_its_program",
    "job.sweep_gave_up: the service manager gave no answer, so this sweep asks it nothing more",
    "job.unknown",
    "jobs_asked.not_kept",
    "jobs_heard.not_kept",
    "keeper.failed",
    "keeper.failed_starts_still_counted: the service manager still counts this keeper's earlier failed starts, so it may wait minutes before it starts the keeper again",
    "keeper.hand_hold_not_ended",
    "keeper.keepers_not_told",
    "keeper.keepers_unread",
    "keeper.landings_unread",
    "keeper.load_unread",
    "keeper.merges_unread",
    "keeper.not_disabled: no run is open, but this keeper's service still starts at every login; the next keeper that finds no open run tries again",
    "keeper.on_down_failed",
    "keeper.question_defaults_not_counted",
    "keeper.slow_manager_not_told",
    "keeper.stopped",
    "keeper.tidy_failed",
    "keeper.units_not_counted",
    "kept.dropped",
    "kept.not_compared",
    "kept.not_dropped",
    "kept_of_session.unread",
    "kept_out.setting_not_read",
    "kept_still.changes_not_read",
    "kept_still.conflicts_not_read",
    "kept_still.illegal",
    "kept_still.not_kept",
    "lander.fetch_failed",
    "landing.ref_kept",
    "landing.usage_unread",
    "landing.work_tree_kept",
    "lane.build_wait_not_ended",
    "lane.build_wait_not_recorded",
    "lane.build_wait_started",
    "lane.claims_held",
    "lane.first_look_not_recorded",
    "lane.pause_not_ended",
    "lane.pause_not_recorded",
    "lane.paused_for_usage",
    "lane.probe_failed",
    "lane.room_wait_not_ended",
    "lane.room_wait_not_recorded",
    "lane.room_wait_started",
    "lane.stops_claiming",
    "lane.take_failed",
    "lane.take_waits_out_github",
    "lane.waits_out_an_outage",
    "log.not_compared",
    "look.moved",
    "look.not_kept",
    "mcp.answer_not_kept",
    "mcp.brought_ref_kept",
    "mcp.build_passed_over",
    "mcp.call_not_begun",
    "mcp.copies_not_removed",
    "mcp.guard_left_out",
    "mcp.harness_file_held_back",
    "mcp.held_unit_not_picked_up",
    "mcp.lander_unread",
    "mcp.left_jobs_not_stopped",
    "mcp.outputs_not_cut",
    "mcp.own_build_unread",
    "mcp.owner_take_held",
    "mcp.parent_unread",
    "mcp.program_not_started",
    "mcp.remotes_unread",
    "mcp.room_wait_not_taken_over",
    "mcp.running_jobs_not_listed",
    "mcp.script_tool_left_out",
    "mcp.server_not_noted",
    "mcp.session_lock_not_held",
    "mcp.sessions_not_searched",
    "mcp.started_job_not_remembered",
    "mcp.take_over_failed",
    "mcp.wanted_call_not_noted",
    "mcp.waits_not_taken_over",
    "merge.left_out_unread",
    "messages.failed",
    "missing_program.not_kept",
    "news.reminder_not_kept",
    "news.wait_unread",
    "ntfy.quiet_hours_unread: nothing is held, and the send that follows is refused for the same reason",
    "opened_session.gone_not_given_up",
    "opened_session.mark_not_removed",
    "opened_session.not_marked",
    "os.held_peak_left",
    "os.jobs_slice_refused",
    "os.manager_calls_not_kept",
    "os.manager_calls_unread",
    "os.place_in_line_left",
    "os.reservation_left",
    "os.timer_stamp_left",
    "overlap.pull_request_unread",
    "overlap.unit_unread",
    "own_build.moved",
    "own_build.not_kept_current",
    "own_build.put_off",
    "plan_try.not_kept",
    "probe.could_not_tell",
    "probe.not_yet",
    "provider.illegal",
    "provider.moved",
    "pull_request.after_review_failed",
    "pull_request.failed_base_unknown",
    "pull_request.head_ancestry_unknown",
    "pull_request.merge_queue_unknown",
    "pull_request.merged_files_unknown",
    "pull_request.not_handed_over",
    "pull_request.not_written_again",
    "pull_request.remarks_heard_refs_left",
    "pull_request.repair_notes_unread",
    "pull_request_news.look_failed",
    "readiness.refused",
    "recap.chats_unread",
    "recap.commit_unread",
    "recap.exchanges_unread",
    "recap.files_unread",
    "recap.kept_unread",
    "recap.link_unread",
    "recap.not_made",
    "recap.not_read_for_what_was_left",
    "recap.not_written",
    "recap.passed_over",
    "recap.state_unread",
    "recap.told_not_kept",
    "recap.told_unread",
    "recap.transcript_unread",
    "remote.not_asked",
    "remote_branch.kept",
    "replies.failed: replies to messages were not read, and are read again later from the same place",
    "restore.timer_left: it finds its command ended and runs nothing",
    "roles.not_shared",
    "run.branch_kept",
    "run.lane_left_down",
    "run.left_wait_unread",
    "run.not_marked_not_counted",
    "run.started_jobs_not_stopped",
    "run.work_tree_kept",
    "schedule.abandoned",
    "schedule.between_polls_failed",
    "schedule.end_dropped: the run had already ended or was taken again",
    "schedule.failed",
    "scratch.not_removed",
    "scratch.pass_not_begun",
    "search_index.commits_unread",
    "secrets.env_files_not_read",
    "session.tree_at_start_unread",
    "session_word.file_passed_over",
    "session_word.old_not_dropped",
    "settle_command.illegal",
    "settle_command.moved",
    "settle_command.not_kept",
    "stack_check.illegal",
    "stack_check.moved",
    "stack_check.not_kept",
    "stack_lander.builds_left_to_their_holder",
    "stack_lander.builds_not_given_back",
    "stack_lander.did_not_say_it_runs",
    "stack_lander.did_not_say_what_is_checked",
    "stack_lander.dropped_tip_not_fetched",
    "stack_lander.failures_not_forgotten",
    "stack_lander.first_look_not_recorded",
    "stack_lander.gated",
    "stack_lander.gates_it_not_written_again",
    "stack_lander.ignored_files_not_removed",
    "stack_lander.left_during_the_round",
    "stack_lander.let_go",
    "stack_lander.list_not_read_again",
    "stack_lander.look_at_conflicts_failed",
    "stack_lander.move_not_read",
    "stack_lander.not_written_again",
    "stack_lander.resolvers_failed",
    "stack_lander.round_failed",
    "stack_lander.runs_again",
    "stack_lander.set_apart",
    "stack_lander.settled_conflict_no_longer_fits",
    "stack_lander.settles_no_conflicts",
    "stack_lander.started_over",
    "stack_lander.still_says_it_runs",
    "stack_lander.toolchain_not_kept",
    "stack_lander.toolchain_unknown",
    "stack_lander.waits_for_another",
    "status.base_moves_unread",
    "status.claim_hold_unread",
    "status.disk_reading_not_kept",
    "status.lander_unread",
    "status.last_answers_not_kept",
    "status.last_answers_unread",
    "status.listings_not_kept",
    "status.listings_unread",
    "status.locks_unread",
    "status.machine_not_read",
    "status.may_sleep_unknown",
    "status.not_read",
    "status.observation_unread",
    "status.broken_guards_not_read",
    "status.opened_sessions_not_read",
    "status.own_build_unread",
    "status.pinned_since_unknown",
    "status.sign_in_after_a_reboot_unknown",
    "status.tracked_files_not_read",
    "status.wf_behind_unknown",
    "step.unread_from_another_build",
    "store.moved",
    "store.not_written",
    "store.rows_not_carried",
    "take.queued_issue_passed_over",
    "take.queued_issues_wait_out_github",
    "tidy.kept_tips_failed",
    "tidy.left_for_later",
    "tidy.not_given_back",
    "tidy.stopped",
    "together.request_unread",
    "tool.change_not_undone",
    "tools_watch.unread",
    "tree.starts_empty",
    "trees.not_cleaned",
    "trial.candidate_log_unread",
    "trial.cannot_resume",
    "trial.friction_uncounted",
    "trial.leaks_unread",
    "trial.log_unread",
    "trial.not_tidied",
    "trial.room_waits_unread",
    "trial.service_not_stopped",
    "undo.made",
    "unlanded.answer_unread",
    "up.in_flight_unknown",
    "up.keeper_not_started_again: up --back stopped the run's keeper and could not start it again, so nothing brings the lanes back until up runs again",
    "up.keeper_not_started_again: up stopped the run's keeper and could not start it again, so nothing brings the lanes back until up runs again",
    "up.lanes_not_seen_moved: a lane started before this up may claim before it is stopped",
    "up.last_way_back_not_removed",
    "up.look_failed",
    "up.no_way_back",
    "up.replays_again",
    "up.unit_carried",
    "up.way_back_not_retracted",
    "update.tree_kept",
    "usage.not_kept",
    "usage.unreadable",
    "wait.unread_from_another_build",
    "work.login_unknown",
    "work.no_upstream",
];
const SPANS_WITH_NO_WORDS_OF_A_SESSION: &[&str] =
    &["cmd", "doctor.session", "list_targets", "soak.kill"];

const RUN_IS_THE_NUMBER_OF_A_RUN: &[&str] = &[
    "goals.run_summarized",
    "schedule",
    "schedule.abandoned",
    "schedule.dated_ahead: the run before was dated ahead of the clock, so the function counted as due",
    "schedule.end_dropped: the run had already ended or was taken again",
    "schedule.ended",
    "schedule.failed",
    "schedule.taken",
    "up.move_back",
    "up_goes_back",
    "up_leaves",
];

const SAYS_WHY: &[&str] = &["error", "why"];

const SAY_WHAT_A_TRIALS_SESSION_SAID_IN_A_WORLD_OF_ITS_OWN: &[&str] = &[
    "plan.accepted",
    "plan.refused",
    "trial.asked",
    "trial.ended",
];

const HOLDS_NO_WORDS_IN: &[(&str, &str)] = &[
    ("git.stale_lock_removed", "why"),
    ("job.left_without_room", "why"),
    ("job.refused", "why"),
    ("job.waits_for_room", "why"),
    ("owner.acted", "question"),
    ("owner.acted", "run"),
    ("question.added", "question"),
    ("question.resolved", "question"),
];

const SAYS_WHAT_A_SESSION_SAID: &[&str] = &[
    "Said",
    "SaidRecord",
    "Submission",
    "answer",
    "prompt",
    "report",
    "transcript",
];
const WRITES_A_FILE: &[&str] = &["File", "OpenOptions", "fs", "write_github"];

enum Words {
    KeptIn(&'static str),
    NotKept(&'static str),
}

const WRITERS: &[(&str, Words)] = &[
    (
        "crates/cases/src/check.rs",
        Words::NotKept("a sealed check's verdict on a case"),
    ),
    (
        "crates/cases/src/given.rs",
        Words::NotKept("the inputs written into a case someone asks for, under cases/"),
    ),
    (
        "crates/cases/src/manifest.rs",
        Words::NotKept("a case someone asks for, under cases/"),
    ),
    (
        "crates/cases/src/trial.rs",
        Words::NotKept("the assignment a trial begins with, in the trial's own world"),
    ),
    ("crates/follow-ups/src/kept.rs", Words::KeptIn("follow-ups")),
    (
        "crates/goals/src/listing.rs",
        Words::NotKept("GitHub's list of goals"),
    ),
    (
        "crates/goals/src/posted.rs",
        Words::NotKept("which issue the digest goes to"),
    ),
    (
        "crates/guards/src/kept/restore.rs",
        Words::NotKept("files of the checkout, put back where they were"),
    ),
    (
        "crates/guards/src/sent_out/ignored.rs",
        Words::NotKept("a .gitignore as one call would leave it, removed once git has read it"),
    ),
    (
        "crates/guards/src/tried/case.rs",
        Words::NotKept("the public words of one call, in a file someone asks for"),
    ),
    (
        "crates/guides/src/correction.rs",
        Words::NotKept("a guide for the repository, in the checkout, for a person to accept"),
    ),
    (
        "crates/harness/src/chosen_tests.rs",
        Words::NotKept("the git directory of the work tree, which goes with the tree"),
    ),
    (
        "crates/harness/src/defect_reports.rs",
        Words::NotKept("an empty lock file"),
    ),
    (
        "crates/harness/src/propose.rs",
        Words::NotKept("an empty lock file"),
    ),
    (
        "crates/harness/src/readings/kept.rs",
        Words::KeptIn("readings"),
    ),
    (
        "crates/harness/src/splitting.rs",
        Words::NotKept("the git directory of the work tree, which goes with the tree"),
    ),
    (
        "crates/harness/src/tell_owner.rs",
        Words::NotKept("the git directory of the work tree, which goes with the tree"),
    ),
    (
        "crates/lane/src/asked_review.rs",
        Words::NotKept("a reviewer's prompt beside its copy of the files, removed with the copy"),
    ),
    (
        "crates/lane/src/each_package.rs",
        Words::NotKept("a workspace's manifests in a temporary folder, removed once it is read"),
    ),
    (
        "crates/lane/src/files_copy.rs",
        Words::NotKept("a tool's answer beside a copy of the files, removed with the copy"),
    ),
    (
        "crates/lane/src/files_here.rs",
        Words::NotKept("a copy of git's index"),
    ),
    (
        "crates/lane/src/issue_queue/conditional.rs",
        Words::NotKept("what GitHub last said of the queue's issues"),
    ),
    (
        "crates/lane/src/issue_titles.rs",
        Words::NotKept("titles of GitHub's issues"),
    ),
    (
        "crates/lane/src/issues.rs",
        Words::NotKept("GitHub's lists of issues"),
    ),
    (
        "crates/lane/src/kept_texts.rs",
        Words::NotKept("texts of GitHub's issues, for a trial"),
    ),
    (
        "crates/lane/src/left_out.rs",
        Words::NotKept("a copy of git's index, removed once a merge is read"),
    ),
    (
        "crates/lane/src/pictures.rs",
        Words::NotKept("pictures of GitHub's issues"),
    ),
    (
        "crates/lane/src/review.rs",
        Words::NotKept("the paths a review changed"),
    ),
    (
        "crates/lane/src/roles.rs",
        Words::NotKept("the roles GitHub says accounts have in a repository"),
    ),
    ("crates/lane/src/session.rs", Words::KeptIn("prompts")),
    (
        "crates/lane/src/sign_in.rs",
        Words::NotKept("which GitHub login a token command signs in, and a digest of its token"),
    ),
    (
        "crates/mining/src/fix.rs",
        Words::NotKept("a drafted fix and its evidence, in two files someone asks for"),
    ),
    (
        "crates/os/src/supervisor.rs",
        Words::NotKept("the output file of a job, which its command writes"),
    ),
    (
        "crates/os/src/systemd.rs",
        Words::NotKept("the unit file of a service"),
    ),
    (
        "crates/proof/src/base_tests.rs",
        Words::NotKept("tests put into a tree of the base commit"),
    ),
    (
        "crates/soak/src/rig.rs",
        Words::NotKept("the soak test's own files"),
    ),
    (
        "crates/test-factory/src/plans.rs",
        Words::NotKept("what a planned command prints, in the temporary folder of a test"),
    ),
    (
        "crates/test-factory/src/session.rs",
        Words::NotKept("the files a planned session writes, in the temporary folder of a test"),
    ),
    (
        "crates/test-factory/src/world.rs",
        Words::NotKept("the repository a test makes, in its temporary folder"),
    ),
    (
        "crates/test-github/src/fake_gh.rs",
        Words::NotKept("what a test's stand-in for GitHub answers, in its temporary folder"),
    ),
    (
        "crates/wf/src/factory/question_comments.rs",
        Words::NotKept("an empty lock file"),
    ),
    (
        "crates/wf/src/factory/unapproved_tests.rs",
        Words::NotKept("a test's own files"),
    ),
    (
        "crates/wf/src/factory/words_tests.rs",
        Words::NotKept("a test's own files"),
    ),
    (
        "crates/wf/src/guard/packs.rs",
        Words::NotKept("the names of the guards in each pack and when each was first there"),
    ),
    (
        "crates/wf/src/guard/script_tests.rs",
        Words::NotKept("a test's own files"),
    ),
    (
        "crates/wf/src/kept_answers.rs",
        Words::NotKept("what a tool found in the checkout, under a hash of what it was asked"),
    ),
    (
        "crates/wf/src/on_a_copy.rs",
        Words::NotKept("the task a command gives, in the state directory made for that session"),
    ),
];

const READS_TRANSCRIPTS: &[&str] = &[
    "calls_in_thread",
    "calls_in_transcript",
    "default_projects_dir",
    "parse_kept_transcript",
    "session_calls",
    "thread_calls",
    "transcript_files",
];
const READS_THROUGH_FACTS: &[&str] = &[
    "Event", "Facts", "Sessions", "What", "facts_of", "line", "read",
];

const READERS: &[(&str, Option<&facts::Place>)] = &[
    ("crates/cost/src/changes.rs", None),
    ("crates/cost/src/opened.rs", None),
    ("crates/cost/src/replies.rs", None),
    ("crates/facts/src/changes.rs", None),
    ("crates/facts/src/export.rs", None),
    ("crates/facts/src/export/file.rs", None),
    ("crates/facts/src/export/own.rs", None),
    ("crates/facts/src/for_the_person.rs", None),
    ("crates/facts/src/lib.rs", None),
    ("crates/facts/src/past.rs", None),
    ("crates/facts/src/picked_up.rs", None),
    ("crates/facts/src/picked_up/known.rs", None),
    (
        "crates/facts/src/search/found.rs",
        Some(&facts::SEARCH_INDEX),
    ),
    ("crates/facts/src/search/tool.rs", None),
    ("crates/facts/src/sessions.rs", Some(&facts::SESSION_FACTS)),
    ("crates/facts/src/start.rs", None),
    ("crates/facts/src/views.rs", None),
    ("crates/facts/src/views/changes.rs", None),
    ("crates/facts/src/views/compactions.rs", None),
    ("crates/facts/src/views/export.rs", None),
    ("crates/facts/src/views/find.rs", None),
    ("crates/facts/src/views/forget.rs", None),
    ("crates/facts/src/views/formats.rs", None),
    ("crates/facts/src/views/harness.rs", None),
    ("crates/facts/src/views/list.rs", None),
    ("crates/facts/src/views/picked_up.rs", None),
    ("crates/facts/src/views/show.rs", None),
    ("crates/facts/src/views/start.rs", None),
    ("crates/facts/src/views/time.rs", None),
    ("crates/facts/src/views/week.rs", None),
    ("crates/facts/src/week.rs", None),
    (
        "crates/follow-ups/src/collect.rs",
        Some(&follow_ups::FOLLOW_UPS),
    ),
    (
        "crates/follow-ups/src/transcript.rs",
        Some(&follow_ups::FOLLOW_UPS),
    ),
    ("crates/guides/src/notes.rs", None),
    ("crates/guides/src/used/came.rs", None),
    ("crates/improve/src/look.rs", None),
    ("crates/lane/src/claude.rs", None),
    ("crates/lane/src/claude_calls.rs", None),
    ("crates/lane/src/lib.rs", None),
    ("crates/lane/src/owner_calls.rs", Some(&facts::COPIED_CALLS)),
    ("crates/lane/src/t3.rs", None),
    ("crates/lane/src/taken_by.rs", Some(&facts::COPIED_CALLS)),
    ("crates/mining/src/before_after.rs", None),
    ("crates/mining/src/before_after/effect.rs", None),
    ("crates/mining/src/before_after/measure.rs", None),
    ("crates/mining/src/call_failures.rs", None),
    ("crates/mining/src/figures.rs", None),
    ("crates/mining/src/opened.rs", None),
    ("crates/mining/src/picked.rs", None),
    ("crates/mining/src/repo_pieces.rs", None),
    ("crates/recaps/src/checked.rs", None),
    ("crates/recaps/src/checked/view.rs", None),
    ("crates/recaps/src/command.rs", Some(&recaps::RECAPS)),
    ("crates/recaps/src/evidence.rs", Some(&recaps::RECAPS)),
    ("crates/recaps/src/exchanges.rs", Some(&recaps::RECAPS)),
    ("crates/recaps/src/hand_over.rs", None),
    ("crates/recaps/src/pointed.rs", Some(&recaps::RECAPS)),
    ("crates/recaps/src/subagents.rs", Some(&recaps::RECAPS)),
    ("crates/together/src/asked.rs", None),
    ("crates/wf/src/commands/reports.rs", None),
    ("crates/wf/src/repo_checks_view/sessions.rs", None),
    ("crates/wf/src/report.rs", None),
    ("crates/wf/src/report/checkout.rs", None),
    ("crates/wf/src/report/checkout/removed.rs", None),
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Written {
    name: Option<String>,
    fields: BTreeSet<String>,
    ids: BTreeSet<String>,
}

impl Written {
    fn may_hold_words_in(&self, field: &str) -> bool {
        self.fields.contains(field)
            && !self.ids.contains(field)
            && !(field == "run"
                && RUN_IS_THE_NUMBER_OF_A_RUN.contains(&self.name.as_deref().unwrap_or_default()))
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

fn tokens(source: &str) -> Vec<TokenTree> {
    source.parse::<TokenStream>().unwrap().into_iter().collect()
}

fn is_punct(token: Option<&TokenTree>, wanted: char) -> bool {
    matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == wanted)
}

fn marks_tests(token: Option<&TokenTree>) -> bool {
    matches!(token, Some(TokenTree::Group(group))
        if group.delimiter() == Delimiter::Bracket
            && group.stream().to_string().replace(' ', "") == "cfg(test)")
}

fn ends_item(token: &TokenTree) -> bool {
    is_punct(Some(token), ';')
        || matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace)
}

fn without_tests(tokens: &[TokenTree]) -> Vec<TokenTree> {
    let mut kept = Vec::new();
    let mut rest = tokens;
    while let Some(token) = rest.first() {
        if is_punct(Some(token), '#') && marks_tests(rest.get(1)) {
            let end = rest.iter().position(ends_item).unwrap_or(rest.len() - 1);
            rest = &rest[end + 1..];
        } else {
            kept.push(token.clone());
            rest = &rest[1..];
        }
    }
    kept
}

fn written(tokens: &[TokenTree]) -> Vec<Written> {
    calls_of(EVENT_MACROS, event_in, tokens)
}

fn opened(tokens: &[TokenTree]) -> Vec<Written> {
    calls_of(SPAN_MACROS, span_in, tokens)
}

fn calls_of(
    macros: &[&str],
    read: fn(&[TokenTree]) -> Written,
    tokens: &[TokenTree],
) -> Vec<Written> {
    let mut found = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let TokenTree::Group(group) = token else {
            continue;
        };
        let inside: Vec<TokenTree> = group.stream().into_iter().collect();
        let is_call = at >= 2
            && is_punct(tokens.get(at - 1), '!')
            && matches!(&tokens[at - 2], TokenTree::Ident(ident)
                if macros.contains(&ident.to_string().as_str()));
        if is_call {
            found.push(read(&inside));
        }
        found.extend(calls_of(macros, read, &inside));
    }
    found
}

fn is_an_id(argument: &[TokenTree]) -> bool {
    matches!(argument, [.., TokenTree::Punct(dot), TokenTree::Literal(first)]
        if dot.as_char() == '.' && first.to_string() == "0")
}

fn event_in(arguments: &[TokenTree]) -> Written {
    let mut event = Written {
        name: None,
        fields: BTreeSet::new(),
        ids: BTreeSet::new(),
    };
    for argument in arguments.split(|token| is_punct(Some(token), ',')) {
        match argument {
            [message @ TokenTree::Literal(_)] => {
                event.name = literal_name(message);
                break;
            }
            [
                TokenTree::Ident(key),
                TokenTree::Punct(colon),
                name @ TokenTree::Literal(_),
            ] if key == "name" && colon.as_char() == ':' => {
                event.name = literal_name(name);
            }
            _ => match field_in(argument) {
                Some(field) if field == "message" => {
                    event.name = argument.last().and_then(literal_name);
                }
                field => {
                    event
                        .ids
                        .extend(field.clone().filter(|_| is_an_id(argument)));
                    event.fields.extend(field);
                }
            },
        }
    }
    event
}

fn span_in(arguments: &[TokenTree]) -> Written {
    let mut arguments = arguments.split(|token| is_punct(Some(token), ','));
    let name = arguments.find_map(|argument| match argument {
        [name @ TokenTree::Literal(_)] => Some(literal_name(name)),
        _ => None,
    });
    let arguments: Vec<&[TokenTree]> = arguments.collect();
    let ids = arguments.iter().filter(|argument| is_an_id(argument));
    Written {
        name: name.flatten(),
        ids: ids.filter_map(|argument| field_in(argument)).collect(),
        fields: arguments
            .iter()
            .filter_map(|argument| field_in(argument))
            .collect(),
    }
}

fn literal_name(token: &TokenTree) -> Option<String> {
    let TokenTree::Literal(literal) = token else {
        return None;
    };
    let text = literal.to_string();
    let name = text.strip_prefix('"')?.strip_suffix('"')?;
    (!name.contains(['{', '}'])).then(|| name.to_owned())
}

fn field_in(argument: &[TokenTree]) -> Option<String> {
    let has_sigil = is_punct(argument.first(), '%') || is_punct(argument.first(), '?');
    let mut field = String::new();
    for token in &argument[usize::from(has_sigil)..] {
        match token {
            TokenTree::Ident(ident) => field.push_str(&ident.to_string()),
            TokenTree::Punct(punct) if punct.as_char() == '.' => field.push('.'),
            TokenTree::Punct(punct) if punct.as_char() == '=' => break,
            _ => return None,
        }
    }
    (!field.is_empty()).then_some(field)
}

fn lost(name: &str, fields: &[&str], rows: &[Written]) -> Option<String> {
    let missing = rows
        .iter()
        .filter(|row| row.name.as_deref() == Some(name))
        .map(|row| {
            fields
                .iter()
                .copied()
                .filter(|field| !row.fields.contains(*field))
                .collect::<Vec<_>>()
        })
        .min_by_key(Vec::len);
    match missing {
        Some(fields) if fields.is_empty() => None,
        Some(fields) => Some(format!("without its field {}", fields.join(", "))),
        None => Some(format!(
            "nowhere, so its fields {} are lost",
            fields.join(", ")
        )),
    }
}

fn no_longer_written(event: &ReadEvent, by: &str, rows: &[Written]) -> Option<String> {
    let lost = lost(event.name, event.fields, rows)?;
    Some(format!(
        "{by} writes the event {} {lost}: mining would count zero without a word. The log stores an event under its message, and under name: only when it has no message. Write it again, or update {} and then {DECLARED_IN}",
        event.name, event.reader
    ))
}

fn no_longer_opened(span: &ReadSpan, rows: &[Written]) -> Option<String> {
    let lost = lost(span.name, span.fields, rows)?;
    Some(format!(
        "{} opens the span {} {lost}: mining would lose what ran inside it. Open it again, or update {} and then {SPANS_DECLARED_IN}",
        span.opened_in, span.name, span.reader
    ))
}

fn declared_in_source(path: &str) -> impl Iterator<Item = &'static ReadEvent> {
    READ_EVENTS
        .iter()
        .filter(move |event| matches!(event.writer, Writer::PrivateCodeIn(file) if file == path))
}

fn lost_from_source(path: &str, source: &str) -> Vec<String> {
    let source = without_tests(&tokens(source));
    let events = written(&source);
    let spans = opened(&source);
    declared_in_source(path)
        .filter_map(|event| no_longer_written(event, path, &events))
        .chain(
            READ_SPANS
                .iter()
                .filter(|span| span.opened_in == path)
                .filter_map(|span| no_longer_opened(span, &spans)),
        )
        .collect()
}

fn undeclared(source: &str) -> Vec<String> {
    written(&tokens(source))
        .into_iter()
        .filter_map(|row| match row.name {
            Some(name) if READ_EVENTS.iter().any(|event| event.name == name) => None,
            Some(name) => Some(format!(
                "the fixture event {name} is not declared: add it with its writer to {DECLARED_IN}"
            )),
            None => Some(format!(
                "a fixture event with the fields {:?} has no literal name: make its message the event's name, without placeholders, so that it can be looked up in {DECLARED_IN}",
                row.fields
            )),
        })
        .collect()
}

fn logged_by(writer: Writer) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    let transcript = Transcript {
        tools: ["just check", "/opt/toy submit"]
            .map(|command| ToolCall {
                name: String::from("Bash"),
                input: serde_json::json!({"command": command}).to_string(),
                ..ToolCall::default()
            })
            .into(),
        ..Transcript::default()
    };
    let workspace = Path::new("/w");
    let submit_command = &["/opt/toy", "submit"].map(String::from);
    let (unit, attempt, effect, job) = (UnitId(1), 1, 5, jobs::JobId(70));
    let (layer, guard) = logdb::open(
        &wf::log_path(state.path()),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    test_log::captured_by(layer, || match writer {
        Writer::LogSessionEnded => lane::log_session_ended(&lane::SessionEnded {
            unit,
            attempt,
            effect,
            job,
            workspace,
            submit_command,
            said: &Said::Silent,
            transcript: &transcript,
        }),
        Writer::LogReviewEnded => lane::log_review_ended(&lane::ReviewEnded {
            unit,
            attempt,
            effect,
            reviewed: &Reviewed::NoVerdict {
                why: String::from("fixture"),
            },
            session: None,
            diffed_from: None,
            what_else: None,
            reviewer: Some(Reviewer {
                job,
                workspace,
                submit_command,
                transcript: &transcript,
            }),
        }),
        Writer::PrivateCodeIn(path) => panic!("{path} has no public function to call"),
    });
    drop(guard);
    state
}

fn rows_in(state: &Path) -> Vec<Written> {
    logdb::Reader::open(&wf::log_path(state), None)
        .unwrap()
        .events(&logdb::Filter {
            limit: u32::MAX,
            ..logdb::Filter::default()
        })
        .unwrap()
        .into_iter()
        .map(|row| Written {
            name: Some(row.name),
            fields: row.fields.as_object().unwrap().keys().cloned().collect(),
            ids: BTreeSet::new(),
        })
        .collect()
}

fn mined(state: &Path) -> String {
    let log = StateLog::open(state).unwrap();
    let calls = log.calls(None, &[]).unwrap();
    format!(
        "{:#?}\n{:#?}\n{:#?}\n{:#?}",
        calls.sessions,
        calls.workspaces,
        mining::friction(&calls),
        log.logged_sessions(None).unwrap()
    )
}

fn keep_only_what_is_declared(state: &Path, writer: Writer) {
    let log = rusqlite::Connection::open(wf::log_path(state)).unwrap();
    for row in rows_in(state) {
        let name = row.name.unwrap();
        let declared = READ_EVENTS
            .iter()
            .find(|event| event.writer == writer && event.name == name);
        let Some(declared) = declared else {
            log.execute("DELETE FROM event WHERE name = ?1", [&name])
                .unwrap();
            continue;
        };
        for field in &row.fields {
            if !declared.fields.contains(&field.as_str()) {
                log.execute(
                    "UPDATE event SET fields = json_remove(fields, '$.' || ?1) WHERE name = ?2",
                    [field, &name],
                )
                .unwrap();
            }
        }
    }
}

#[test]
fn what_mining_reads_is_still_written_by_the_public_functions() {
    let lost: Vec<String> = [
        (Writer::LogSessionEnded, "lane::log_session_ended"),
        (Writer::LogReviewEnded, "lane::log_review_ended"),
    ]
    .into_iter()
    .flat_map(|(writer, by)| {
        let state = logged_by(writer);
        let rows = rows_in(state.path());
        READ_EVENTS
            .iter()
            .filter(move |event| event.writer == writer)
            .filter_map(move |event| no_longer_written(event, by, &rows))
    })
    .collect();
    assert!(lost.is_empty(), "{}", lost.join("\n"));
}

#[test]
fn what_mining_reads_is_still_written_in_private_code() {
    let paths: BTreeSet<&str> = READ_EVENTS
        .iter()
        .filter_map(|event| match event.writer {
            Writer::PrivateCodeIn(path) => Some(path),
            Writer::LogSessionEnded | Writer::LogReviewEnded => None,
        })
        .chain(READ_SPANS.iter().map(|span| span.opened_in))
        .collect();
    let lost: Vec<String> = paths
        .into_iter()
        .flat_map(|path| lost_from_source(path, &read(&root().join(path))))
        .collect();
    assert!(lost.is_empty(), "{}", lost.join("\n"));
}

#[test]
fn what_mining_finds_needs_no_event_or_field_that_is_not_declared() {
    for writer in [Writer::LogSessionEnded, Writer::LogReviewEnded] {
        let state = logged_by(writer);
        store::Store::open(
            &state.path().join(wf::DATABASE_FILE),
            uuid::Uuid::from_u128(1),
        )
        .unwrap();
        let from_every_field = mined(state.path());
        keep_only_what_is_declared(state.path(), writer);
        assert_eq!(
            mined(state.path()),
            from_every_field,
            "A reader uses an event or field that {DECLARED_IN} leaves out for {writer:?}: add it there"
        );
    }
}

#[test]
fn every_event_a_fixture_writes_is_declared() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let found: Vec<String> = std::fs::read_dir(tests)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .flat_map(|path| undeclared(&read(&path)))
        .collect();
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn a_renamed_event_or_a_dropped_field_names_the_event_the_field_and_the_reader() {
    let path = "crates/lane/src/tools.rs";
    let source = read(&root().join(path));
    for (from, to) in [
        ("\"check.tried\"", "\"check.attempted\""),
        ("\"check.tried\"\n", "\"check.attempted\"\n"),
        ("\"check.tried\"\n", "\"tried {check}\"\n"),
        ("verdict = answer.verdict(),", ""),
    ] {
        assert!(source.contains(from), "{path} holds no {from:?}");
        let lost = lost_from_source(path, &source.replace(from, to));
        assert_eq!(lost.len(), 1, "{lost:#?}");
        for named in [
            "check.tried",
            "verdict",
            "crates/mining/src/check_reruns.rs",
        ] {
            assert!(lost[0].contains(named), "no {named} in: {}", lost[0]);
        }
    }
}

#[test]
fn a_renamed_span_or_its_dropped_field_names_the_span_the_field_and_the_reader() {
    let path = "crates/wf/src/factory/mcp.rs";
    let source = read(&root().join(path));
    let span = r#"info_span!("owner_session", owner_session)"#;
    assert!(source.contains(span), "{path} holds no {span}");
    for (to, how) in [
        (
            r#"info_span!("owner_server", owner_session)"#,
            "nowhere, so its fields owner_session",
        ),
        (
            r#"info_span!("owner_session", server = owner_session)"#,
            "without its field owner_session",
        ),
        (
            r#"info_span!("owner_session")"#,
            "without its field owner_session",
        ),
        (
            r#"info!(owner_session, "owner_session")"#,
            "nowhere, so its fields owner_session",
        ),
    ] {
        let lost = lost_from_source(path, &source.replace(span, to));
        assert_eq!(lost.len(), 1, "{to}: {lost:#?}");
        for named in [
            "the span owner_session",
            how,
            "StateLog::owner_sessions in crates/mining/src/owners.rs",
        ] {
            assert!(lost[0].contains(named), "no {named} in: {}", lost[0]);
        }
    }
}

#[test]
fn a_span_is_read_under_its_first_literal_with_the_fields_after_it() {
    for arguments in [
        r#""a.b", unit = 1, %why"#,
        r#"Level::INFO, "a.b", unit = 1, %why"#,
        r#"target: "c.d", parent: &outer, "a.b", unit = 1, %why"#,
    ] {
        let span = span_in(&tokens(arguments));
        assert_eq!(span.name.as_deref(), Some("a.b"), "{arguments}");
        assert_eq!(
            span.fields,
            ["unit", "why"].map(String::from).into(),
            "{arguments}"
        );
    }
}

#[test]
fn a_fixture_event_that_is_not_declared_or_has_no_literal_name_is_refused() {
    let refused = undeclared(
        r#"fn fixture() {
            tracing::info!(name: "session.ended", unit = 1, "session.ended");
            tracing::info!(name: "session.finished", unit = 1, "session.finished");
            tracing::info!(name: "session.ended", unit = 1, "session.stopped");
            tracing::info!(name: NAME, unit = 1, "{NAME}");
            tracing::info!(name: "session.ended", unit = 1, "ended {unit}");
            tracing::info!(unit = 1, "session.ended");
            tracing::info!(name: "session.ended", unit = 1);
        }"#,
    );
    let expected = [
        "session.finished",
        "session.stopped",
        "no literal name",
        "no literal name",
    ];
    assert_eq!(refused.len(), expected.len(), "{refused:#?}");
    for (refused, named) in refused.iter().zip(expected) {
        assert!(refused.contains(named), "no {named} in: {refused}");
    }
}

#[test]
fn an_event_is_read_under_the_name_the_log_stores() {
    for (arguments, stored) in [
        (r#"name: "a.b", unit = 1, "c.d""#, Some("c.d")),
        (r#"name: "a.b", unit = 1, "c {}", unit"#, None),
        (r#"name: "a.b", unit = 1, message = "c.d""#, Some("c.d")),
        (r#"name: "a.b", unit = 1, message"#, None),
        (r#"name: "a.b", unit = 1"#, Some("a.b")),
        (r#"unit = 1, "c.d""#, Some("c.d")),
        ("unit = 1", None),
    ] {
        let event = event_in(&tokens(arguments));
        assert_eq!(event.name.as_deref(), stored, "{arguments}");
        assert_eq!(event.fields, [String::from("unit")].into(), "{arguments}");
    }
}

#[test]
fn a_source_is_read_for_every_form_of_field_and_not_for_its_tests() {
    let source = r#"
        #[cfg(test)]
        use other::thing;
        fn log() {
            tracing::info!(name: "a.b", unit = self.unit.0, check, %why, ?how, at.path = %p.display(), "a {}", hidden);
        }
        #[cfg(test)]
        mod tests {
            fn log() { tracing::info!(name: "only.in_tests", "only.in_tests"); }
        }
    "#;
    assert_eq!(
        written(&without_tests(&tokens(source))),
        [Written {
            name: None,
            fields: ["unit", "check", "why", "how", "at.path"]
                .map(String::from)
                .into(),
            ids: [String::from("unit")].into(),
        }]
    );
}

const NO_REASON_FOR_IDLING: &[&str] = &[
    "lane.claims_nothing_now",
    "lane.handed_back_outside_labels",
    "lane.idle_ended",
    "lane.kind_wont_fit",
    "lane.nothing_to_take",
    "lane.pause_not_recorded",
    "lane.probe_failed",
    "lane.passed_over_for_level",
    "lane.ready_under_other_labels",
    "lane.resumed",
];

#[test]
fn every_event_a_lane_logs_between_units_is_counted_as_a_reason_or_known_to_be_none() {
    let unknown: Vec<String> = [
        "crates/lane/src/work.rs",
        "crates/lane/src/idle_log.rs",
        "crates/lane/src/outage.rs",
    ]
    .into_iter()
    .flat_map(|path| written(&without_tests(&tokens(&read(&root().join(path))))))
    .filter_map(|event| event.name)
    .filter(|name| name.starts_with("lane."))
    .filter(|name| !NO_REASON_FOR_IDLING.contains(&name.as_str()))
    .filter(|name| !mining::Idle::iter().any(|idle| idle.event() == Some(name)))
    .collect();
    assert!(
        unknown.is_empty(),
        "spent lanes would call a lane that logged one of these idle for no reason: {}. Add a reason to Idle in crates/mining/src/lanes_spent.rs and to {DECLARED_IN}, or name the event in NO_REASON_FOR_IDLING",
        unknown.join(", ")
    );
}

fn literals_in_function(tokens: &[TokenTree], name: &str) -> Option<BTreeSet<String>> {
    fn literals(tokens: impl IntoIterator<Item = TokenTree>, found: &mut BTreeSet<String>) {
        for token in tokens {
            match &token {
                TokenTree::Group(group) => literals(group.stream(), found),
                _ => found.extend(literal_name(&token)),
            }
        }
    }
    let at = tokens.windows(2).position(
        |pair| matches!(pair, [TokenTree::Ident(kind), TokenTree::Ident(named)] if kind == "fn" && named == name),
    )?;
    let body = tokens[at..].iter().find_map(|token| match token {
        TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => Some(group.stream()),
        _ => None,
    })?;
    let mut found = BTreeSet::new();
    literals(body, &mut found);
    Some(found)
}

#[test]
fn a_lane_on_a_terminal_says_it_idles_for_the_reasons_spent_lanes_counts_and_for_no_other() {
    let steps = "crates/wf/src/steps.rs";
    let said = literals_in_function(&tokens(&read(&root().join(steps))), "why_it_idles")
        .unwrap_or_else(|| {
            panic!("{steps} has no why_it_idles: name the function that replaced it here")
        });
    let false_reasons: Vec<&&str> = NO_REASON_FOR_IDLING
        .iter()
        .filter(|name| said.contains(**name))
        .collect();
    assert!(
        false_reasons.is_empty(),
        "a lane logs these without idling for them: take them out of why_it_idles in {steps}: {false_reasons:?}"
    );
    let untold: Vec<&str> = mining::Idle::iter()
        .filter(|idle| idle.event().is_some())
        .map(mining::Idle::name)
        .filter(|name| !said.contains(*name))
        .collect();
    assert!(
        untold.is_empty(),
        "a lane on a terminal idles for these and says nothing: add them to why_it_idles in {steps}: {untold:?}"
    );
}

#[test]
fn every_reason_spent_lanes_counts_is_declared() {
    let undeclared: Vec<&str> = mining::Idle::iter()
        .filter_map(mining::Idle::event)
        .filter(|name| !READ_EVENTS.iter().any(|event| event.name == *name))
        .collect();
    assert!(
        undeclared.is_empty(),
        "add these to {DECLARED_IN}: {}",
        undeclared.join(", ")
    );
}

fn sources() -> Vec<(String, Vec<TokenTree>)> {
    let mut found = Vec::new();
    let mut folders: Vec<PathBuf> = std::fs::read_dir(root().join("crates"))
        .unwrap()
        .map(|entry| entry.unwrap().path().join("src"))
        .collect();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let is_tests = path.file_stem().is_some_and(|name| name == "tests");
            if is_tests {
                continue;
            } else if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let relative = path.strip_prefix(root()).unwrap().display().to_string();
                found.push((relative, without_tests(&tokens(&read(&path)))));
            }
        }
    }
    found.sort_by(|(one, _), (other, _)| one.cmp(other));
    found
}

fn fields_that_hold_words() -> BTreeSet<&'static str> {
    let cut = facts::WORDS_IN_EVENTS
        .iter()
        .flat_map(|(_, fields)| fields.iter().copied());
    HOLDS_WORDS.iter().copied().chain(cut).collect()
}

fn cuts_the_words_of(event: &Written, name: &str) -> bool {
    let cut = facts::WORDS_IN_EVENTS
        .iter()
        .find(|(cut, _)| *cut == name)
        .map(|(_, fields)| *fields);
    cut.is_some_and(|cut| {
        fields_that_hold_words()
            .iter()
            .filter(|field| event.may_hold_words_in(field))
            .all(|field| cut.contains(field) || HOLDS_NO_WORDS_IN.contains(&(name, *field)))
    })
}

fn says_only_why(event: &Written) -> bool {
    fields_that_hold_words()
        .into_iter()
        .chain(NAMES_A_SESSION.iter().copied())
        .filter(|field| event.may_hold_words_in(field))
        .all(|field| SAYS_WHY.contains(&field))
}

fn cuts_the_words_of_span(span: &Written, name: &str) -> bool {
    let cut = facts::WORDS_IN_SPANS.iter().find(|(cut, _)| *cut == name);
    cut.is_some_and(|(_, cut)| {
        fields_that_hold_words()
            .iter()
            .filter(|field| span.may_hold_words_in(field))
            .all(|field| cut.contains(field))
    })
}

fn spans_not_listed_as_kept(path: &str, source: &[TokenTree]) -> Vec<String> {
    let words = fields_that_hold_words();
    opened(source)
        .into_iter()
        .filter(|span| words.iter().any(|field| span.may_hold_words_in(field)))
        .filter(|span| {
            !span.name.as_deref().is_some_and(|name| {
                cuts_the_words_of_span(span, name) || SPANS_WITH_NO_WORDS_OF_A_SESSION.contains(&name)
            })
        })
        .map(|span| {
            format!(
                "{path} opens the span {:?} with the fields {:?}, so the log may keep words of a session that facts forget does not remove: add the span with each such field to WORDS_IN_SPANS in crates/facts/src/kept/logged_words.rs, or, if it can hold no command, path or text of a session, to SPANS_WITH_NO_WORDS_OF_A_SESSION in crates/mining/tests/events.rs",
                span.name.unwrap_or_default(),
                span.fields
            )
        })
        .collect()
}

fn not_listed_as_kept(path: &str, source: &[TokenTree]) -> Vec<String> {
    let named = || {
        let words = fields_that_hold_words();
        words.into_iter().chain(NAMES_A_SESSION.iter().copied())
    };
    written(source)
        .into_iter()
        .filter(|event| named().any(|field| event.may_hold_words_in(field)))
        .filter(|event| {
            !event.name.as_deref().is_some_and(|name| {
                facts::COPIED_EVENTS.contains(&name)
                    || cuts_the_words_of(event, name)
                    || SAY_WHAT_A_TRIALS_SESSION_SAID_IN_A_WORLD_OF_ITS_OWN.contains(&name)
                    || HOLD_NO_WORDS_OF_A_SESSION.contains(&name)
                    || HOLD_WORDS_OF_NO_SESSION.contains(&name)
                    || says_only_why(event) && SAY_WHY_IN_WORDS_OF_WF.contains(&name)
            })
        })
        .map(|event| {
            format!(
                "{path} logs {:?} with the fields {:?}, so the log may keep words of a session that facts forget does not remove: add the event to COPIED_EVENTS in crates/facts/src/kept/copied.rs, or, if the rest of the row has to stay, the event with each such field to WORDS_IN_EVENTS in crates/facts/src/kept/logged_words.rs, or, if it can hold no command, path or text of a session, to HOLD_NO_WORDS_OF_A_SESSION in crates/mining/tests/events.rs, or, if all it holds is an error or a reason that wf itself words, to SAY_WHY_IN_WORDS_OF_WF there",
                event.name.unwrap_or_default(),
                event.fields
            )
        })
        .collect()
}

fn names_in(tokens: &[TokenTree]) -> BTreeSet<String> {
    tokens
        .iter()
        .flat_map(|token| match token {
            TokenTree::Ident(ident) => BTreeSet::from([ident.to_string()]),
            TokenTree::Group(group) => names_in(&group.stream().into_iter().collect::<Vec<_>>()),
            TokenTree::Punct(_) | TokenTree::Literal(_) => BTreeSet::new(),
        })
        .collect()
}

fn taken_from_facts(tokens: &[TokenTree]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (at, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Ident(ident)
                if ident == "facts"
                    && is_punct(tokens.get(at + 1), ':')
                    && is_punct(tokens.get(at + 2), ':') =>
            {
                found.extend(names_in(&tokens[at + 3..tokens.len().min(at + 4)]));
            }
            TokenTree::Group(group) => {
                let inside: Vec<TokenTree> = group.stream().into_iter().collect();
                found.extend(taken_from_facts(&inside));
            }
            _ => {}
        }
    }
    found
}

fn reads_transcripts(path: &str, source: &[TokenTree]) -> bool {
    let names = names_in(source);
    let has =
        |names: &BTreeSet<String>, wanted: &[&str]| wanted.iter().any(|name| names.contains(*name));
    has(&names, READS_TRANSCRIPTS)
        || if path.starts_with("crates/facts/") {
            names.contains("Sessions")
        } else {
            has(&taken_from_facts(source), READS_THROUGH_FACTS)
        }
}

fn readers_not_listed(sources: &[(String, Vec<TokenTree>)]) -> Vec<String> {
    sources
        .iter()
        .filter(|(path, source)| reads_transcripts(path, source))
        .filter(|(path, _)| !READERS.iter().any(|(reader, _)| reader == path))
        .map(|(path, _)| {
            format!(
                "{path} reads transcripts and nobody says what it keeps of them: list it in READERS in crates/mining/tests/events.rs, with the facts::Place that counts and removes what it keeps, or with None if it writes nothing of them to a file. The factory takes the place from facts::Keeping::ADDED"
            )
        })
        .collect()
}

fn writes_a_file(source: &[TokenTree]) -> bool {
    source.iter().enumerate().any(|(at, token)| match token {
        TokenTree::Ident(ident) if WRITES_A_FILE.iter().any(|name| ident == name) => {
            let next: Vec<String> = source[at + 1..]
                .iter()
                .take(3)
                .map(ToString::to_string)
                .collect();
            ident == "OpenOptions"
                || ident == "write_github"
                || matches!(next.as_slice(), [one, two, called]
                    if one == ":" && two == ":"
                        && ["write", "create", "create_new", "options", "copy", "OpenOptions"]
                            .contains(&called.as_str()))
        }
        TokenTree::Group(group) => writes_a_file(&group.stream().into_iter().collect::<Vec<_>>()),
        _ => false,
    })
}

fn writes_what_was_said(source: &[TokenTree]) -> bool {
    let names = names_in(source);
    SAYS_WHAT_A_SESSION_SAID
        .iter()
        .any(|name| names.contains(*name))
        && writes_a_file(source)
}

fn writers_not_listed(sources: &[(String, Vec<TokenTree>)]) -> Vec<String> {
    sources
        .iter()
        .filter(|(_, source)| {
            let names = names_in(source);
            SAYS_WHAT_A_SESSION_SAID.iter().any(|name| names.contains(*name)) && writes_a_file(source)
        })
        .filter(|(path, _)| !WRITERS.iter().any(|(writer, _)| writer == path))
        .map(|(path, _)| {
            format!(
                "{path} handles what a session was asked or said and writes files, and nobody says whether it keeps those words: list it in WRITERS in crates/mining/tests/events.rs, as KeptIn the facts::Place that counts and removes them, or as NotKept with what it writes instead"
            )
        })
        .collect()
}

#[test]
fn every_place_that_keeps_something_of_a_session_is_in_the_list_facts_forget_clears() {
    let sources = sources();
    let mut found = readers_not_listed(&sources);
    found.extend(writers_not_listed(&sources));
    found.extend(
        sources
            .iter()
            .flat_map(|(path, source)| not_listed_as_kept(path, source)),
    );
    found.extend(
        sources
            .iter()
            .flat_map(|(path, source)| spans_not_listed_as_kept(path, source)),
    );
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn every_writer_listed_still_writes_what_a_session_said_and_its_place_is_registered() {
    let sources = sources();
    let factory = read(&root().join("crates/harness/src/main.rs"));
    let own = [facts::LOGGED_WORDS, facts::PRINTED, facts::PROMPTS];
    for (path, words) in WRITERS {
        let source = sources.iter().find(|(source, _)| source == path);
        let (_, source) = source.unwrap_or_else(|| panic!("{path} is gone: take it off WRITERS"));
        assert!(
            writes_what_was_said(source),
            "{path} writes nothing a session said any more: take it off WRITERS"
        );
        match words {
            Words::NotKept(what) => assert!(!what.is_empty(), "{path}: say what it writes"),
            Words::KeptIn(place) => assert!(
                own.iter().any(|own| own.name == *place)
                    || factory.contains(&place.replace('-', "_").to_uppercase()),
                "{path} keeps words in {place}, and no factory registers that facts::Place"
            ),
        }
    }
}

#[test]
fn a_new_place_that_keeps_something_of_a_session_is_found() {
    let journals = "use facts::{Sessions, Place}; fn write(sessions: &Sessions) {}";
    let beside_the_views = "use crate::sessions::Sessions;";
    for (path, source) in [
        ("crates/journals/src/lib.rs", journals),
        ("crates/facts/src/kept_facts.rs", beside_the_views),
    ] {
        let found = readers_not_listed(&[(path.to_owned(), tokens(source))]);
        assert_eq!(found.len(), 1, "{path}");
        for said in [path, "facts::Place"] {
            assert!(found[0].contains(said), "{found:#?}");
        }
    }
    for (path, source) in [
        (
            "crates/journals/src/kept.rs",
            "fn keep(said: &Said, to: &Path) { std::fs::write(to, said.report()) }",
        ),
        (
            "crates/lane/src/sent.rs",
            "fn write(prompt: &str) { File::create(PATH)?.write_all(prompt) }",
        ),
    ] {
        let found = writers_not_listed(&[(path.to_owned(), tokens(source))]);
        assert_eq!(found.len(), 1, "{path}");
        for said in [path, "facts::Place"] {
            assert!(found[0].contains(said), "{found:#?}");
        }
    }
    for event in [
        r#"tracing::info!(name: "journal.written", session, "journal.written")"#,
        r#"tracing::debug!(unit, input = call.input, "call.seen")"#,
        r#"tracing::info!(id, argv = format!("{:?}", request.command), "job.begun")"#,
        r#"tracing::debug!(args = args.join(" "), "git.asked")"#,
        r#"tracing::debug!(name: "git.run", args, input, "git.run")"#,
        r#"tracing::warn!(unit, why, "journal.failed")"#,
        r#"tracing::warn!(why, title, "keeper.failed")"#,
        r#"tracing::info!(plan = %arguments, "journal.planned")"#,
        r#"tracing::info!(unit, reason, "journal.asked_for")"#,
        r#"tracing::info!(unit, detail, "journal.moved")"#,
        r#"tracing::info!(unit, run = run.name, "journal.started")"#,
    ] {
        let found = not_listed_as_kept("crates/journals/src/lib.rs", &tokens(event));
        assert_eq!(found.len(), 1, "{event}");
        assert!(found[0].contains("COPIED_EVENTS"), "{found:#?}");
    }
    for span in [
        r#"tracing::info_span!("journal", unit, command = asked.command)"#,
        r#"tracing::info_span!("start_job", unit, job_name = run.name, input)"#,
    ] {
        let found = spans_not_listed_as_kept("crates/journals/src/lib.rs", &tokens(span));
        assert_eq!(found.len(), 1, "{span}");
        assert!(found[0].contains("WORDS_IN_SPANS"), "{found:#?}");
    }
}
