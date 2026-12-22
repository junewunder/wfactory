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

const CALLS: &str = "StateLog::calls in crates/mining/src/calls.rs";
const SESSIONS: &str = "StateLog::logged_sessions in crates/mining/src/offers.rs and StateLog::calls in crates/mining/src/calls.rs";
const DETECTORS: &str = "any detector in crates/mining/src/detectors.rs that counts it";

const TAKEN_BY: Writer = Writer::PrivateCodeIn("crates/lane/src/taken_by.rs");
const CHECK_TOOLS: Writer = Writer::PrivateCodeIn("crates/lane/src/tools.rs");

pub const READ_EVENTS: &[ReadEvent] = &[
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
        fields: &["unit", "attempt", "n", "tool", "input"],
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
        reader: DETECTORS,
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
        reader: DETECTORS,
    },
    ReadEvent {
        name: "tool.called",
        fields: &["unit", "attempt", "effect", "tool", "refused"],
        writer: Writer::PrivateCodeIn("crates/wf/src/mcp.rs"),
        reader: DETECTORS,
    },
];
