use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{App, Call, Ended, Event, Heard, Moment, StartedBy, Step, WayBackToTools};
use crate::install::asks::CLAUDE_CODE;

#[derive(Deserialize)]
struct Input {
    session_id: String,
    cwd: PathBuf,
    agent_id: Option<String>,
    permission_mode: Option<String>,
    #[serde(flatten)]
    at: At,
}

#[derive(Deserialize)]
#[serde(tag = "hook_event_name")]
enum At {
    SessionStart {
        source: Source,
    },
    UserPromptSubmit {
        prompt: String,
    },
    PreToolUse(ToolUse),
    PostToolUse {
        #[serde(flatten)]
        ran: ToolUse,
        #[serde(default, alias = "tool_result")]
        tool_response: Value,
    },
    PostToolUseFailure {
        #[serde(flatten)]
        ran: ToolUse,
        error: String,
    },
    Stop {
        #[serde(default)]
        stop_hook_active: bool,
    },
    SessionEnd,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Source {
    Resume,
    Fork,
    Compact,
    #[serde(other)]
    New,
}

#[derive(Deserialize)]
struct ToolUse {
    tool_use_id: Option<String>,
    tool_name: String,
    #[serde(default)]
    tool_input: Value,
}

impl From<ToolUse> for Call {
    fn from(ran: ToolUse) -> Call {
        Call {
            id: ran.tool_use_id,
            tool: ran.tool_name,
            input: ran.tool_input,
        }
    }
}

impl From<Source> for StartedBy {
    fn from(source: Source) -> StartedBy {
        match source {
            Source::Resume | Source::Fork => StartedBy::Resumed,
            Source::Compact => StartedBy::Compacted,
            Source::New => StartedBy::New,
        }
    }
}

pub const WAY_BACK_TO_ITS_TOOLS: WayBackToTools = WayBackToTools {
    after_a_loss: "Reconnect the server wf under /mcp, or start a new session",
    to_be_asked_for_approval: CLAUDE_CODE.after_a_no,
};
pub const ASKS_A_PERSON_IN: [&str; 4] = ["default", "acceptEdits", "plan", "auto"];
const SHELL: &str = "Bash";
const CHANGE_NOTHING_A_COMMAND_DOES: [&str; 2] = ["description", "timeout"];
const WRITE: &str = "Write";
const RUNS_ON_WHILE_THE_SESSION_WORKS: &str = "Monitor";
const CHANGE_NO_FILE: [&str; 20] = [
    "Agent",
    "AskUserQuestion",
    "Glob",
    "Grep",
    "LS",
    "ListAgents",
    "NotebookRead",
    "Read",
    "SendMessage",
    "Task",
    "TaskCreate",
    "TaskGet",
    "TaskList",
    "TaskOutput",
    "TaskStop",
    "TaskUpdate",
    "TodoWrite",
    "ToolSearch",
    "WebFetch",
    "WebSearch",
];
const ONLY_READ: [&str; 6] = [
    "Read",
    "Glob",
    "Grep",
    "ToolSearch",
    "WebFetch",
    "WebSearch",
];

pub fn call_that_runs(command: &str) -> Call {
    Call {
        id: None,
        tool: SHELL.to_owned(),
        input: json!({ "command": command }),
    }
}

pub fn call_that_edits(file: &Path) -> Call {
    Call {
        id: None,
        tool: WRITE.to_owned(),
        input: json!({ "file_path": file }),
    }
}

pub fn shell_command(call: &Call) -> Option<&str> {
    match call.tool.as_str() {
        SHELL => call.input["command"].as_str(),
        _ => None,
    }
}

pub fn what_makes_it_the_same_call(call: &Call) -> Value {
    let mut input = call.input.clone();
    if call.tool == SHELL
        && let Some(fields) = input.as_object_mut()
    {
        fields.retain(|name, _| !CHANGE_NOTHING_A_COMMAND_DOES.contains(&name.as_str()));
    }
    json!([call.tool, input])
}

pub fn leaves_its_command_running(call: &Call, ended: &Ended) -> bool {
    let Ended::Answered(answer) = ended else {
        return false;
    };
    match call.tool.as_str() {
        SHELL => call.input["run_in_background"] == true || answer["backgroundTaskId"].is_string(),
        tool => tool == RUNS_ON_WHILE_THE_SESSION_WORKS,
    }
}

pub fn only_reads(call: &Call) -> bool {
    ONLY_READ.contains(&call.tool.as_str())
}

fn names_the_edited_file(tool: &str) -> Option<&'static str> {
    match tool {
        "Edit" | "MultiEdit" | WRITE => Some("file_path"),
        "NotebookEdit" => Some("notebook_path"),
        _ => None,
    }
}

pub fn edited_file(call: &Call) -> Option<&Path> {
    let field = names_the_edited_file(&call.tool)?;
    call.input[field].as_str().map(Path::new)
}

pub fn says_what_it_does_in(tool: &str) -> Option<&'static str> {
    match tool {
        SHELL => Some("command"),
        tool => names_the_edited_file(tool),
    }
}

pub fn read_file(call: &Call) -> Option<&Path> {
    let file = match call.tool.as_str() {
        "Read" => &call.input["file_path"],
        "NotebookRead" => &call.input["notebook_path"],
        _ => return None,
    };
    file.as_str().map(Path::new)
}

pub fn changes_no_file(call: &Call) -> bool {
    CHANGE_NO_FILE.contains(&call.tool.as_str())
}

pub fn event(input: &[u8], step: Option<Step>) -> Option<Event> {
    let input: Input = serde_json::from_slice(input).ok()?;
    let moment = match input.at {
        At::SessionStart { source } => Moment::SessionStarts(source.into()),
        At::UserPromptSubmit { prompt } => Moment::PromptSent { prompt },
        At::PreToolUse(asked) => Moment::BeforeTool(asked.into()),
        At::PostToolUse { ran, tool_response } => Moment::AfterTool {
            call: ran.into(),
            ended: Ended::Answered(tool_response),
        },
        At::PostToolUseFailure { ran, error } => Moment::AfterTool {
            call: ran.into(),
            ended: Ended::Failed(error),
        },
        At::Stop { stop_hook_active } => Moment::Stops {
            held_before: stop_hook_active,
        },
        At::SessionEnd => Moment::SessionEnds,
    };
    Some(Event {
        app: App::ClaudeCode,
        session: input.session_id,
        subagent: input.agent_id,
        folder: input.cwd,
        step,
        permission_mode: input.permission_mode,
        moment,
    })
}

fn event_name(moment: &Moment) -> &'static str {
    match moment {
        Moment::SessionStarts(_) => "SessionStart",
        Moment::PromptSent { .. } => "UserPromptSubmit",
        Moment::BeforeTool(_) => "PreToolUse",
        Moment::AfterTool {
            ended: Ended::Answered(_),
            ..
        } => "PostToolUse",
        Moment::AfterTool {
            ended: Ended::Failed(_),
            ..
        } => "PostToolUseFailure",
        Moment::Stops { .. } => "Stop",
        Moment::SessionEnds => "SessionEnd",
    }
}

pub fn reply(moment: &Moment, heard: &Heard) -> Option<Value> {
    let mut reply = Map::new();
    let mut of_event = Map::new();
    if !heard.for_person.is_empty() {
        reply.insert("systemMessage".into(), json!(heard.for_person.join("\n")));
    }
    if !heard.for_agent.is_empty() {
        of_event.insert(
            "additionalContext".into(),
            json!(heard.for_agent.join("\n\n")),
        );
    }
    if !heard.refusals.is_empty() {
        let why = json!(heard.refusals.join("\n\n"));
        if matches!(moment, Moment::BeforeTool(_)) {
            of_event.insert("permissionDecision".into(), json!("deny"));
            of_event.insert("permissionDecisionReason".into(), why);
        } else {
            reply.insert("decision".into(), json!("block"));
            reply.insert("reason".into(), why);
        }
    } else if !heard.asks.is_empty() {
        of_event.insert("permissionDecision".into(), json!("ask"));
        of_event.insert(
            "permissionDecisionReason".into(),
            json!(heard.asks.join("\n\n")),
        );
    }
    if !of_event.is_empty() {
        of_event.insert("hookEventName".into(), json!(event_name(moment)));
        reply.insert("hookSpecificOutput".into(), Value::Object(of_event));
    }
    (!reply.is_empty()).then_some(Value::Object(reply))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook::{Answer, CallEnd};

    #[test]
    fn a_call_failed_by_the_apps_word_or_by_the_exit_code_in_its_answer() {
        let runs = |app: App, background: bool| {
            let mut call = app.call_that_runs("make");
            call.input["run_in_background"] = json!(background);
            call
        };
        let codex = |code: &str| json!(format!("{code}\nWall time: 1s\nOutput:\nExit code: 7"));
        let gemini = |rest: &str| json!({"llmContent": format!("Output: Exit Code: 7{rest}")});
        for (app, answer, end) in [
            (App::ClaudeCode, json!({"stdout": "x"}), CallEnd::Succeeded),
            (App::Codex, codex("Exit code: 0"), CallEnd::Succeeded),
            (App::Codex, codex("Exit code: 1"), CallEnd::Failed),
            (
                App::Codex,
                codex("Process exited with code 2"),
                CallEnd::Failed,
            ),
            (App::Codex, codex("Still going"), CallEnd::NotTold),
            (App::Cursor, json!({"exitCode": 0}), CallEnd::Succeeded),
            (App::Cursor, json!({"exitCode": 1}), CallEnd::Failed),
            (App::Gemini, gemini(""), CallEnd::Succeeded),
            (App::Gemini, gemini("\nExit Code: 1"), CallEnd::Failed),
        ] {
            let ended = Ended::Answered(answer.clone());
            let found = app.how_it_ended(&runs(app, false), &ended);
            assert_eq!(found, end, "{app}: {answer}");
        }
        let app = App::ClaudeCode;
        let failed = Ended::Failed(String::from("Exit code 1"));
        assert_eq!(
            app.how_it_ended(&runs(app, false), &failed),
            CallEnd::Failed
        );
        let left_running = Ended::Answered(json!({}));
        let found = app.how_it_ended(&runs(app, true), &left_running);
        assert_eq!(found, CallEnd::NotTold);
    }

    fn read(fields: Value) -> Option<Event> {
        let mut input = json!({"session_id": "s1", "cwd": "/repo/sub", "transcript_path": "/t"});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        Event::read(App::ClaudeCode, input.to_string().as_bytes(), None)
    }

    fn moment(fields: Value) -> Moment {
        read(fields).unwrap().moment
    }

    fn stop(held_before: bool) -> Event {
        read(json!({"hook_event_name": "Stop", "stop_hook_active": held_before})).unwrap()
    }

    #[test]
    fn a_command_runs_on_after_its_answer_when_it_was_sent_to_the_background_at_first_or_later() {
        let call = |tool: &str, input: Value| Call {
            id: None,
            tool: tool.to_owned(),
            input,
        };
        let asked = call(
            "Bash",
            json!({"command": "make", "run_in_background": true}),
        );
        let plain = call(
            "Bash",
            json!({"command": "make", "run_in_background": false}),
        );
        let watch = call("Monitor", json!({"command": "make"}));
        let answered = |answer: Value| Ended::Answered(answer);
        let runs_on =
            |call: &Call, ended: &Ended| App::ClaudeCode.leaves_its_command_running(call, ended);
        assert!(runs_on(&asked, &answered(json!({}))));
        assert!(runs_on(&watch, &answered(json!({}))));
        assert!(runs_on(
            &plain,
            &answered(json!({"backgroundTaskId": "b1"}))
        ));
        assert!(!runs_on(&plain, &answered(json!({"stdout": "done"}))));
        assert!(!runs_on(&plain, &answered(json!("done"))));
        assert!(!runs_on(&asked, &Ended::Failed(String::from("refused"))));
    }

    #[test]
    fn what_started_a_session_is_new_resumed_or_compacted_also_for_a_word_not_known_yet() {
        for (source, by) in [
            ("startup", StartedBy::New),
            ("clear", StartedBy::New),
            ("resume", StartedBy::Resumed),
            ("fork", StartedBy::Resumed),
            ("compact", StartedBy::Compacted),
            ("teleported", StartedBy::New),
        ] {
            assert_eq!(
                moment(json!({"hook_event_name": "SessionStart", "source": source})),
                Moment::SessionStarts(by),
                "{source}"
            );
        }
    }

    #[test]
    fn a_tool_call_carries_its_subagent_its_input_and_how_it_ended() {
        let call = Call {
            id: Some(String::from("t1")),
            tool: String::from("Bash"),
            input: json!({"command": "false"}),
        };
        let fields = |event: &str| {
            json!({
                "hook_event_name": event, "agent_id": "a1", "tool_use_id": "t1",
                "tool_name": "Bash", "tool_input": {"command": "false"},
                "tool_response": {"stdout": "x"}, "error": "Exit code 1",
            })
        };
        let before = read(fields("PreToolUse")).unwrap();
        assert_eq!(before.subagent.as_deref(), Some("a1"));
        assert_eq!(before.folder, PathBuf::from("/repo/sub"));
        assert_eq!(before.moment, Moment::BeforeTool(call.clone()));
        for (event, ended) in [
            ("PostToolUse", Ended::Answered(json!({"stdout": "x"}))),
            (
                "PostToolUseFailure",
                Ended::Failed(String::from("Exit code 1")),
            ),
        ] {
            let call = call.clone();
            assert_eq!(moment(fields(event)), Moment::AfterTool { call, ended });
        }
    }

    #[test]
    fn input_that_is_no_known_moment_is_no_event() {
        for input in ["", "{", "[]", "{}", r#"{"hook_event_name":"Stop"}"#] {
            assert_eq!(Event::read(App::ClaudeCode, input.as_bytes(), None), None);
        }
        assert_eq!(read(json!({"hook_event_name": "SubagentStop"})), None);
    }

    fn answers() -> [Answer; 5] {
        [
            Answer::ForAgent(String::from("one")),
            Answer::Nothing,
            Answer::Refusal(String::from("no")),
            Answer::ForPerson(String::from("seen")),
            Answer::ForAgent(String::from("two")),
        ]
    }

    #[test]
    fn a_refusal_before_a_call_denies_it_and_elsewhere_blocks_with_every_text_still_told() {
        let called = json!({"tool_name": "Bash", "tool_input": {}, "error": "e"});
        let at = |event: &str| {
            let mut fields = called.clone();
            fields["hook_event_name"] = json!(event);
            fields["prompt"] = json!("p");
            fields["source"] = json!("startup");
            read(fields).unwrap().tell(&answers()).reply.unwrap()
        };
        assert_eq!(
            at("PreToolUse"),
            json!({
                "systemMessage": "seen",
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "additionalContext": "one\n\ntwo",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": "no",
                }
            })
        );
        for event in ["UserPromptSubmit", "PostToolUse", "PostToolUseFailure"] {
            assert_eq!(
                at(event),
                json!({
                    "systemMessage": "seen",
                    "decision": "block",
                    "reason": "no",
                    "hookSpecificOutput": {
                        "hookEventName": event,
                        "additionalContext": "one\n\ntwo",
                    }
                })
            );
        }
        assert_eq!(
            at("SessionStart")["hookSpecificOutput"]["additionalContext"],
            "one\n\nno\n\ntwo",
            "a session's start cannot be refused, so the agent is told why instead"
        );
    }

    #[test]
    fn a_session_that_ends_hears_nothing_whatever_the_handlers_say() {
        let ends = read(json!({"hook_event_name": "SessionEnd", "reason": "clear"})).unwrap();
        assert_eq!(ends.moment, Moment::SessionEnds);
        assert_eq!(ends.tell(&answers()).reply, None);
    }

    #[test]
    fn at_a_stop_every_text_makes_one_message_and_a_session_held_before_hears_none() {
        assert_eq!(
            stop(false).tell(&answers()).reply,
            Some(json!({
                "systemMessage": "seen",
                "decision": "block",
                "reason": "one\n\nno\n\ntwo",
            }))
        );
        assert_eq!(
            stop(true).tell(&answers()).reply,
            Some(json!({"systemMessage": "seen"}))
        );
        assert_eq!(
            stop(true).tell(&[Answer::ForAgent("one".into())]).reply,
            None
        );
        for blank in [
            Answer::Nothing,
            Answer::ForAgent(String::from(" \n")),
            Answer::ForPerson(String::new()),
        ] {
            assert_eq!(stop(false).tell(&[blank]).reply, None);
        }
    }
}
