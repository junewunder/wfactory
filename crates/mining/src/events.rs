#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Writer {
    LogSessionEnded,
    LogReviewEnded,
    PrivateCodeIn(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadEvent {
    pub name: &'static str,
    pub fields: &'static [&'static str],
    pub writer: Writer,
    pub reader: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadSpan {
    pub name: &'static str,
    pub fields: &'static [&'static str],
    pub opened_in: &'static str,
    pub reader: &'static str,
}

const CALLS: &str = "StateLog::calls in crates/mining/src/calls.rs";
const SESSIONS: &str = "StateLog::logged_sessions in crates/mining/src/offers.rs and StateLog::calls in crates/mining/src/calls.rs";
const DETECTORS: &str = "any detector in crates/mining/src/detectors.rs that counts it";
const CHECKS_TRIED: &str = "StateLog::check_reruns in crates/mining/src/check_reruns.rs, StateLog::looked_in_on_while_running in crates/mining/src/looks.rs and answers_of_checks in crates/facts/src/logged.rs";
const FACTS: &str =
    "Log::open in crates/facts/src/logged.rs, for facts list, facts show and facts harness";
const GUARDS: &str = "Heard::since in crates/facts/src/guards/fired.rs, for facts guards";
const KEPT: &str = "groups in crates/facts/src/kept/copied.rs and Whose::read in crates/facts/src/kept/whose.rs, for facts kept and facts forget";
const UNITS_TAKEN: &str =
    "units_sessions_took in crates/facts/src/kept/units.rs, for cost sessions";
const LOOKS: &str = "StateLog::looked_in_on_while_running in crates/mining/src/looks.rs";
const OWNER_SESSIONS: &str = "StateLog::owner_sessions in crates/mining/src/owners.rs";
const OFFERED_TO_OPENED: &str = "StateLog::tools_served in crates/mining/src/opened_offers.rs";
const TAKINGS: &str = "StateLog::takings in crates/mining/src/opened.rs, which counts a session once though its transcript holds the same calls";

const WORKER_SESSIONS_STARTED: &str =
    "StateLog::count_in_worker_sessions in crates/mining/src/count.rs";

const ARMS_GIVEN: &str = "StateLog::arms_given in crates/mining/src/given.rs";

const TAKEN_BY: Writer = Writer::PrivateCodeIn("crates/lane/src/taken_by.rs");
const CHECK_TOOLS: Writer = Writer::PrivateCodeIn("crates/lane/src/tools.rs");
const HARNESS_TOOLS: Writer = Writer::PrivateCodeIn("crates/wf/src/mcp.rs");
const LANES_SPENT: &str = "StateLog::marks in crates/mining/src/lanes_spent.rs, which counts a lane's idle time by reason";
const LANE_LIVES: &str = "StateLog::lives, runs and marks in crates/mining/src/lanes_spent.rs";
const LANE_WORK: &str = "crates/lane/src/work.rs";
const LANDINGS: &str = "landings in crates/mining/src/spent_trend.rs, which times a pull request from finished to merged";
const PULL_REQUESTS: Writer = Writer::PrivateCodeIn("crates/lane/src/pull_request.rs");
const HOOKS: &str = "crates/wf/src/factory/hook.rs";
const OWNER_SERVER: &str = "crates/wf/src/factory/mcp.rs";

const fn told_by_the_idle_log(name: &'static str) -> ReadEvent {
    ReadEvent {
        name,
        fields: &["holder", "idle_ms"],
        writer: Writer::PrivateCodeIn("crates/lane/src/idle_log.rs"),
        reader: LANES_SPENT,
    }
}

pub const READ_EVENTS: &[ReadEvent] = &[
    ReadEvent {
        name: "unit.taken_by_hand",
        fields: &["id", "holder"],
        writer: Writer::PrivateCodeIn("crates/tracker/src/take_unit.rs"),
        reader: UNITS_TAKEN,
    },
    ReadEvent {
        name: "unit.claimed_outside",
        fields: &["id", "holder"],
        writer: Writer::PrivateCodeIn("crates/tracker/src/outside.rs"),
        reader: UNITS_TAKEN,
    },
    ReadEvent {
        name: "session.tool",
        fields: &["unit", "attempt", "job", "n", "tool", "input"],
        writer: Writer::LogSessionEnded,
        reader: CALLS,
    },
    ReadEvent {
        name: "session.ended",
        fields: &[
            "unit",
            "attempt",
            "job",
            "effect",
            "workspace",
            "submit",
            "tool_calls",
        ],
        writer: Writer::LogSessionEnded,
        reader: SESSIONS,
    },
    ReadEvent {
        name: "review.tool",
        fields: &["unit", "attempt", "job", "n", "tool", "input"],
        writer: Writer::LogReviewEnded,
        reader: CALLS,
    },
    ReadEvent {
        name: "review.ended",
        fields: &[
            "unit",
            "attempt",
            "job",
            "effect",
            "workspace",
            "submit",
            "tool_calls",
        ],
        writer: Writer::LogReviewEnded,
        reader: SESSIONS,
    },
    ReadEvent {
        name: "session.tool",
        fields: &["unit", "attempt", "subagent", "n", "tool", "input"],
        writer: TAKEN_BY,
        reader: CALLS,
    },
    ReadEvent {
        name: "session.ended",
        fields: &["unit", "attempt", "effect", "workspace", "tool_calls"],
        writer: TAKEN_BY,
        reader: SESSIONS,
    },
    ReadEvent {
        name: "check.tried",
        fields: &["unit", "attempt", "effect", "check", "job", "verdict"],
        writer: CHECK_TOOLS,
        reader: CHECKS_TRIED,
    },
    ReadEvent {
        name: "check.passed_on_tree",
        fields: &["unit", "attempt", "effect", "check", "job", "gate_takes_it"],
        writer: CHECK_TOOLS,
        reader: DETECTORS,
    },
    ReadEvent {
        name: "job.looked_in_on",
        fields: &["unit", "attempt", "effect", "job", "state"],
        writer: Writer::PrivateCodeIn("crates/lane/src/session_jobs.rs"),
        reader: LOOKS,
    },
    ReadEvent {
        name: "job.looked_in_on",
        fields: &["owner_session", "job", "state"],
        writer: Writer::PrivateCodeIn("crates/lane/src/owner.rs"),
        reader: LOOKS,
    },
    ReadEvent {
        name: "check.tried_by_owner_session",
        fields: &["owner_session", "check", "job", "verdict"],
        writer: Writer::PrivateCodeIn("crates/lane/src/owner_check.rs"),
        reader: LOOKS,
    },
    ReadEvent {
        name: "tools.offered",
        fields: &["unit", "attempt", "effect", "kind", "tools"],
        writer: HARNESS_TOOLS,
        reader: "StateLog::tool_offers in crates/mining/src/offered.rs",
    },
    ReadEvent {
        name: "tools.offered",
        fields: &["owner_session", "tools", "checks", "jobs"],
        writer: HARNESS_TOOLS,
        reader: OFFERED_TO_OPENED,
    },
    ReadEvent {
        name: "mcp.owner_session_started",
        fields: &["owner_session", "opened_session"],
        writer: Writer::PrivateCodeIn(OWNER_SERVER),
        reader: OFFERED_TO_OPENED,
    },
    ReadEvent {
        name: "tool.called",
        fields: &["unit", "attempt", "effect", "tool", "refused"],
        writer: HARNESS_TOOLS,
        reader: DETECTORS,
    },
    ReadEvent {
        name: "tool.called",
        fields: &["owner_session", "tool", "refused"],
        writer: HARNESS_TOOLS,
        reader: OWNER_SESSIONS,
    },
    ReadEvent {
        name: "mcp.owner_session_started",
        fields: &["owner_session"],
        writer: Writer::PrivateCodeIn(OWNER_SERVER),
        reader: OWNER_SESSIONS,
    },
    ReadEvent {
        name: "job.started_by_owner_session",
        fields: &["owner_session", "run"],
        writer: Writer::PrivateCodeIn("crates/lane/src/owner.rs"),
        reader: OWNER_SESSIONS,
    },
    ReadEvent {
        name: "session.tool",
        fields: &["thread", "subagent"],
        writer: TAKEN_BY,
        reader: OWNER_SESSIONS,
    },
    ReadEvent {
        name: "session.tool",
        fields: &["session", "thread"],
        writer: TAKEN_BY,
        reader: TAKINGS,
    },
    ReadEvent {
        name: "session.ended",
        fields: &["session", "thread"],
        writer: TAKEN_BY,
        reader: TAKINGS,
    },
    ReadEvent {
        name: "worker.selected",
        fields: &["job"],
        writer: Writer::PrivateCodeIn("crates/lane/src/session.rs"),
        reader: WORKER_SESSIONS_STARTED,
    },
    ReadEvent {
        name: "worker.selected",
        fields: &["effect", "effort_set"],
        writer: Writer::PrivateCodeIn("crates/lane/src/session.rs"),
        reader: ARMS_GIVEN,
    },
    ReadEvent {
        name: "arm.given",
        fields: &["unit", "attempt", "fingerprint", "fingerprints_by_effort"],
        writer: Writer::PrivateCodeIn("crates/harness/src/arm.rs"),
        reader: ARMS_GIVEN,
    },
    ReadEvent {
        name: "fence.ready_for_review",
        fields: &["unit"],
        writer: PULL_REQUESTS,
        reader: LANDINGS,
    },
    ReadEvent {
        name: "pull_request.merged",
        fields: &["unit"],
        writer: PULL_REQUESTS,
        reader: LANDINGS,
    },
    ReadEvent {
        name: "session.ended",
        fields: &[
            "unit",
            "attempt",
            "job",
            "effect",
            "workspace",
            "tool_calls",
            "provider",
            "said",
        ],
        writer: Writer::LogSessionEnded,
        reader: FACTS,
    },
    ReadEvent {
        name: "review.ended",
        fields: &[
            "unit",
            "attempt",
            "job",
            "effect",
            "workspace",
            "tool_calls",
            "provider",
            "reviewed",
        ],
        writer: Writer::LogReviewEnded,
        reader: FACTS,
    },
    ReadEvent {
        name: "worker.selected",
        fields: &[
            "unit",
            "attempt",
            "job",
            "session",
            "provider",
            "effect",
            "commit",
            "uncommitted_files",
        ],
        writer: Writer::PrivateCodeIn("crates/lane/src/session.rs"),
        reader: FACTS,
    },
    ReadEvent {
        name: "tools.offered",
        fields: &["unit", "attempt", "effect", "build"],
        writer: HARNESS_TOOLS,
        reader: FACTS,
    },
    ReadEvent {
        name: "tools.offered",
        fields: &["owner_session", "build"],
        writer: HARNESS_TOOLS,
        reader: FACTS,
    },
    ReadEvent {
        name: "mcp.owner_session_started",
        fields: &["owner_session", "opened_session"],
        writer: Writer::PrivateCodeIn(OWNER_SERVER),
        reader: FACTS,
    },
    ReadEvent {
        name: "hook.answered",
        fields: &["handler", "answered"],
        writer: Writer::PrivateCodeIn(HOOKS),
        reader: FACTS,
    },
    ReadEvent {
        name: "guard.allowed",
        fields: &["session", "call", "why"],
        writer: Writer::PrivateCodeIn("crates/wf/src/guard/refusals.rs"),
        reader: KEPT,
    },
    ReadEvent {
        name: "guard.fired",
        fields: &["session", "guard", "watching"],
        writer: Writer::PrivateCodeIn("crates/wf/src/guard.rs"),
        reader: FACTS,
    },
    ReadEvent {
        name: "guard.fired",
        fields: &[
            "guard", "answer", "session", "subagent", "call", "instead", "script", "watching",
        ],
        writer: Writer::PrivateCodeIn("crates/wf/src/guard.rs"),
        reader: GUARDS,
    },
    ReadEvent {
        name: "guard.new_in_pack",
        fields: &["guard"],
        writer: Writer::PrivateCodeIn("crates/wf/src/guard/packs.rs"),
        reader: GUARDS,
    },
    ReadEvent {
        name: "guard.fired",
        fields: &["session", "call", "instead"],
        writer: Writer::PrivateCodeIn("crates/wf/src/guard.rs"),
        reader: KEPT,
    },
    ReadEvent {
        name: "owner_session.tool",
        fields: &["holder", "input"],
        writer: Writer::PrivateCodeIn("crates/lane/src/owner_calls.rs"),
        reader: KEPT,
    },
    ReadEvent {
        name: "session.tool",
        fields: &["unit", "attempt", "session", "thread"],
        writer: TAKEN_BY,
        reader: KEPT,
    },
    ReadEvent {
        name: "session.ended",
        fields: &["unit", "attempt", "session", "thread"],
        writer: TAKEN_BY,
        reader: KEPT,
    },
    ReadEvent {
        name: "conflict.session_ended",
        fields: &["session"],
        writer: Writer::PrivateCodeIn("crates/harness/src/settle_conflict.rs"),
        reader: KEPT,
    },
    ReadEvent {
        name: "conflict.moved",
        fields: &["why"],
        writer: Writer::PrivateCodeIn("crates/lane/src/stack_lander/conflicts.rs"),
        reader: KEPT,
    },
    ReadEvent {
        name: "job.launched",
        fields: &["id", "tag"],
        writer: Writer::PrivateCodeIn("crates/jobs/src/lib.rs"),
        reader: KEPT,
    },
    ReadEvent {
        name: "job.ended",
        fields: &["id"],
        writer: Writer::PrivateCodeIn("crates/jobs/src/lib.rs"),
        reader: FACTS,
    },
    ReadEvent {
        name: "guide.delivered",
        fields: &["session", "guide"],
        writer: Writer::PrivateCodeIn("crates/guides/src/given.rs"),
        reader: FACTS,
    },
    ReadEvent {
        name: "harness_change.looked_at",
        fields: &["piece", "commit", "measure"],
        writer: Writer::PrivateCodeIn("crates/mining/src/before_after.rs"),
        reader: "looked_at_before in crates/mining/src/before_after.rs, which counts the measures looked at for one change",
    },
    told_by_the_idle_log("lane.nothing_to_take"),
    told_by_the_idle_log("lane.idle_ended"),
    told_by_the_idle_log("lane.waiting"),
    told_by_the_idle_log("lane.blocked"),
    told_by_the_idle_log("lane.blocked_on_owner"),
    told_by_the_idle_log("lane.left_running"),
    told_by_the_idle_log("lane.queue_full"),
    told_by_the_idle_log("lane.every_listed_issue_held_elsewhere"),
    told_by_the_idle_log("lane.take_failed"),
    told_by_the_idle_log("lane.take_waits_out_github"),
    told_by_the_idle_log("lane.stops_claiming"),
    told_by_the_idle_log("lane.claims_held"),
    told_by_the_idle_log("lane.run_moves"),
    told_by_the_idle_log("lane.nothing_fits"),
    told_by_the_idle_log("lane.under_their_level"),
    told_by_the_idle_log("lane.approved_by_others"),
    told_by_the_idle_log("lane.only_other_labels"),
    told_by_the_idle_log(
        "lane.finishes_waits: the stop time passed, so it claims nothing and only resumes units whose wait ends within the grace period",
    ),
    told_by_the_idle_log("lane.waits_out_an_outage"),
];

pub const READ_SPANS: &[ReadSpan] = &[
    ReadSpan {
        name: "hook",
        fields: &["session"],
        opened_in: HOOKS,
        reader: FACTS,
    },
    ReadSpan {
        name: "owner_session",
        fields: &["owner_session"],
        opened_in: OWNER_SERVER,
        reader: OWNER_SESSIONS,
    },
    ReadSpan {
        name: "step",
        fields: &["kind"],
        opened_in: "crates/lane/src/journal.rs",
        reader: WORKER_SESSIONS_STARTED,
    },
    ReadSpan {
        name: "lane",
        fields: &["holder"],
        opened_in: LANE_WORK,
        reader: LANE_LIVES,
    },
    ReadSpan {
        name: "cmd",
        fields: &["command"],
        opened_in: "crates/wf/src/lib.rs",
        reader: LANE_LIVES,
    },
    ReadSpan {
        name: "schedule",
        fields: &["lane"],
        opened_in: "crates/wf/src/schedule.rs",
        reader: LANE_LIVES,
    },
    ReadSpan {
        name: "take",
        fields: &["holder"],
        opened_in: LANE_WORK,
        reader: LANE_LIVES,
    },
    ReadSpan {
        name: "run",
        fields: &["unit", "attempt", "holder"],
        opened_in: "crates/lane/src/run.rs",
        reader: LANE_LIVES,
    },
];
