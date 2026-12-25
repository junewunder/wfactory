use crate::session::ToolCall;

pub const CANNOT_READ_ITS_SESSIONS: &str =
    "this worker cannot tell what a session said and did from its output";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEntry {
    pub by_subagent: bool,
    pub what: SaidOrDid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaidOrDid {
    Said(String),
    Thought(String),
    Called {
        id: Option<String>,
        call: ToolCall,
    },
    Answered {
        id: Option<String>,
        failed: bool,
        answer: String,
    },
}

impl SessionEntry {
    pub(crate) fn of_the_session(what: SaidOrDid) -> SessionEntry {
        SessionEntry {
            by_subagent: false,
            what,
        }
    }
}

pub(crate) fn unless_blank(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{CANNOT_READ_ITS_SESSIONS, SaidOrDid, SessionEntry};
    use crate::{ClaudeCode, Codex, Script, ToolCall, Worker};

    fn read(worker: &dyn Worker, lines: &[Value]) -> Vec<SessionEntry> {
        lines
            .iter()
            .flat_map(|line| worker.entries_on(&line.to_string()).unwrap())
            .collect()
    }

    fn called(id: &str, name: &str, input: &str) -> SaidOrDid {
        SaidOrDid::Called {
            id: Some(id.to_owned()),
            call: ToolCall {
                name: name.to_owned(),
                input: input.to_owned(),
                ..ToolCall::default()
            },
        }
    }

    fn answered(id: &str, failed: bool, answer: &str) -> SaidOrDid {
        SaidOrDid::Answered {
            id: Some(id.to_owned()),
            failed,
            answer: answer.to_owned(),
        }
    }

    #[test]
    fn claude_codes_lines_read_as_text_thought_calls_and_answers_in_their_order() {
        let of = |kind: &str, parent: Value, content: Value| json!({"type": kind, "parent_tool_use_id": parent, "message": {"content": content}});
        let lines = [
            json!({"type": "system", "subtype": "init", "session_id": "s"}),
            of(
                "assistant",
                Value::Null,
                json!([
                    {"type": "thinking", "thinking": "Where is it?", "signature": "x"},
                    {"type": "thinking", "thinking": "", "signature": "x"},
                    {"type": "text", "text": "I look.\n\nThen I fix it."},
                    {"type": "tool_use", "id": "a", "name": "Bash", "input": {"command": "ls"}},
                    {"type": "tool_use", "id": "b", "name": "Read", "input": {"file_path": "x"}}
                ]),
            ),
            of(
                "user",
                Value::Null,
                json!([
                    {"type": "tool_result", "tool_use_id": "b", "is_error": true, "content": [{"type": "text", "text": "no x"}]},
                    {"type": "tool_result", "tool_use_id": "a", "content": "y"}
                ]),
            ),
            of(
                "assistant",
                json!("a"),
                json!([{"type": "text", "text": "helping"}]),
            ),
            json!({"type": "result", "subtype": "success", "result": "helping"}),
        ];
        let entries = read(&ClaudeCode::new("m"), &lines);
        let by_subagent: Vec<bool> = entries.iter().map(|entry| entry.by_subagent).collect();
        assert_eq!(
            by_subagent,
            [false, false, false, false, false, false, true]
        );
        let what: Vec<SaidOrDid> = entries.into_iter().map(|entry| entry.what).collect();
        assert_eq!(
            what,
            [
                SaidOrDid::Thought(String::from("Where is it?")),
                SaidOrDid::Said(String::from("I look.\n\nThen I fix it.")),
                called("a", "Bash", "ls"),
                called("b", "Read", r#"{"file_path":"x"}"#),
                answered("b", true, "no x"),
                answered("a", false, "y"),
                SaidOrDid::Said(String::from("helping")),
            ]
        );
    }

    #[test]
    fn codexs_lines_read_as_text_thought_calls_and_answers_in_their_order() {
        let item = |event: &str, item: Value| json!({"type": event, "item": item});
        let lines = [
            json!({"type": "thread.started", "thread_id": "t"}),
            item(
                "item.completed",
                json!({"id": "0", "type": "reasoning", "text": "Where is it?"}),
            ),
            item(
                "item.completed",
                json!({"id": "1", "type": "agent_message", "text": "I look."}),
            ),
            item(
                "item.started",
                json!({"id": "2", "type": "command_execution", "command": "ls", "aggregated_output": "", "status": "in_progress"}),
            ),
            item(
                "item.started",
                json!({"id": "3", "type": "web_search", "query": ""}),
            ),
            item(
                "item.completed",
                json!({"id": "2", "type": "command_execution", "command": "ls", "aggregated_output": "no", "exit_code": 2, "status": "failed"}),
            ),
            item(
                "item.completed",
                json!({"id": "3", "type": "web_search", "query": "how"}),
            ),
            json!({"type": "turn.completed", "usage": {}}),
        ];
        let entries = read(&Codex::new("m"), &lines);
        let what: Vec<SaidOrDid> = entries.into_iter().map(|entry| entry.what).collect();
        assert_eq!(
            what,
            [
                SaidOrDid::Thought(String::from("Where is it?")),
                SaidOrDid::Said(String::from("I look.")),
                called("2", "Bash", "ls"),
                called("2", "Bash", "ls"),
                answered("2", true, "no"),
                called("3", "WebSearch", "\"how\""),
                answered("3", false, ""),
            ],
            "an item's end names its call again, since some have no line at their start"
        );
    }

    #[test]
    fn a_line_that_is_not_whole_or_not_the_workers_own_says_nothing() {
        for worker in [&ClaudeCode::new("m") as &dyn Worker, &Codex::new("m")] {
            for line in ["", "{\"type\":\"assi", "error: no such flag", "[1]", "{}"] {
                assert_eq!(worker.entries_on(line), Ok(Vec::new()), "{line}");
            }
        }
    }

    #[test]
    fn a_worker_without_a_reading_of_its_own_says_it_cannot() {
        let script = Script { command: vec![] };
        assert_eq!(
            script.entries_on("{}"),
            Err(String::from(CANNOT_READ_ITS_SESSIONS))
        );
    }
}
