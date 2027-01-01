use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    App, Call, Ended, Event, Heard, Moment, StartedBy, Step, WayBackToTools, sent_by_a_program,
};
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
        background_tasks: Option<Vec<BackgroundTask>>,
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
struct BackgroundTask {
    id: String,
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
const NAMES_THE_TASK_IT_LEFT_RUNNING: [&str; 2] = ["backgroundTaskId", "taskId"];
const ASKS_ABOUT_A_TASK: &str = "TaskOutput";
const STOPS_A_TASK: [&str; 3] = ["TaskStop", "KillShell", "KillBash"];
const NAMES_THE_TASK_TO_STOP: [&str; 2] = ["task_id", "shell_id"];
const TASK_HAS_ENDED: [&str; 4] = ["completed", "failed", "killed", "stopped"];
const NOTICE_OF_A_TASK: &str = "<task-notification>";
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

pub fn printed(answer: &Value) -> Option<String> {
    if let Some(text) = answer.as_str() {
        return Some(text.to_owned());
    }
    let streams: Vec<&str> = ["stdout", "stderr"]
        .iter()
        .filter_map(|stream| answer[stream].as_str())
        .collect();
    (!streams.is_empty()).then(|| streams.join("\n"))
}

pub fn task_left_running(ended: &Ended) -> Option<&str> {
    let Ended::Answered(answer) = ended else {
        return None;
    };
    NAMES_THE_TASK_IT_LEFT_RUNNING
        .iter()
        .find_map(|name| answer[name].as_str())
}

pub fn tasks_told_ended(moment: &Moment) -> Vec<&str> {
    match moment {
        Moment::PromptSent { prompt } if sent_by_a_program(prompt) => prompt
            .split(NOTICE_OF_A_TASK)
            .skip(1)
            .filter_map(ended_by_notice)
            .collect(),
        Moment::AfterTool {
            call,
            ended: Ended::Answered(answer),
        } => ended_by_call(call, answer).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn ended_by_notice(notice: &str) -> Option<&str> {
    let (about, _) = notice.split_once("<summary>").unwrap_or((notice, ""));
    let told = |start: &str, end: &str| {
        let (_, rest) = about.split_once(start)?;
        rest.split_once(end).map(|(inside, _)| inside.trim())
    };
    let status = told("<status>", "</status>")?;
    let task = told("<task-id>", "</task-id>")?;
    TASK_HAS_ENDED.contains(&status).then_some(task)
}

fn ended_by_call<'a>(call: &'a Call, answer: &'a Value) -> Option<&'a str> {
    if STOPS_A_TASK.contains(&call.tool.as_str()) {
        return NAMES_THE_TASK_TO_STOP
            .iter()
            .find_map(|name| call.input[name].as_str());
    }
    let task = &answer["task"];
    let has_ended = task["status"]
        .as_str()
        .is_some_and(|status| TASK_HAS_ENDED.contains(&status));
    (call.tool == ASKS_ABOUT_A_TASK && has_ended)
        .then(|| task["task_id"].as_str())
        .flatten()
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

pub fn written_text(call: &Call) -> Vec<String> {
    if names_the_edited_file(&call.tool).is_none() {
        return Vec::new();
    }
    let edits = call.input["edits"].as_array().into_iter().flatten();
    std::iter::once(&call.input)
        .chain(edits)
        .flat_map(|input| ["content", "new_string", "new_source"].map(|field| &input[field]))
        .filter_map(|text| Some(text.as_str()?.to_owned()))
        .collect()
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
        At::Stop {
            stop_hook_active,
            background_tasks,
        } => Moment::Stops {
            held_before: stop_hook_active,
            still_running: background_tasks
                .map(|tasks| tasks.into_iter().map(|task| task.id).collect()),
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

    #[test]
    fn what_a_command_printed_is_read_from_the_answer_of_each_app() {
        let streams = json!({"stdout": "a", "stderr": "b", "interrupted": false});
        for (app, answer, printed) in [
            (App::ClaudeCode, streams, Some("a\nb")),
            (App::ClaudeCode, json!({"stdout": ""}), Some("")),
            (App::ClaudeCode, json!({"interrupted": true}), None),
            (
                App::Cursor,
                json!({"exitCode": 0, "stdout": "a"}),
                Some("a"),
            ),
            (
                App::Codex,
                json!("Exit code: 0\nWall time: 1s\nOutput:\na\nb"),
                Some("a\nb"),
            ),
            (
                App::Copilot,
                json!({"result_type": "success", "text_result_for_llm": "a"}),
                Some("a"),
            ),
            (
                App::Gemini,
                json!({"llmContent": "Command: x\nOutput: a\nb"}),
                Some("Command: x\na\nb"),
            ),
        ] {
            let ended = Ended::Answered(answer.clone());
            assert_eq!(app.printed(&ended).as_deref(), printed, "{app}: {answer}");
        }
        assert_eq!(
            App::ClaudeCode.printed(&Ended::Failed(String::from("a"))),
            None
        );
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
    fn a_task_is_told_ended_by_a_notice_a_call_that_stops_it_or_an_answer_about_it() {
        let after = |tool: &str, input: Value, answer: Value| Moment::AfterTool {
            call: Call {
                id: None,
                tool: tool.to_owned(),
                input,
            },
            ended: Ended::Answered(answer),
        };
        let notice = |about: &str| {
            let text = format!("<task-notification>\n<task-id>b1</task-id>\n{about}");
            Moment::PromptSent { prompt: text }
        };
        let asked = |status: &str| {
            let answer = json!({"task": {"task_id": "b1", "status": status}});
            after("TaskOutput", json!({"task_id": "b1"}), answer)
        };
        for told in [
            notice("<status>completed</status>\n<summary>it ended</summary>"),
            after("TaskStop", json!({"task_id": "b1"}), json!({})),
            after("KillShell", json!({"shell_id": "b1"}), json!({})),
            asked("failed"),
        ] {
            assert_eq!(tasks_told_ended(&told), ["b1"], "{told:?}");
        }
        for told in [
            notice("<summary>Monitor event: <status>completed</status></summary>"),
            asked("running"),
            after("Read", json!({"task_id": "b1"}), json!({})),
            Moment::PromptSent {
                prompt: String::from("what is <task-notification><task-id>b1</task-id>?"),
            },
        ] {
            assert_eq!(tasks_told_ended(&told), [""; 0], "{told:?}");
        }
    }

    #[test]
    fn a_stop_tells_which_tasks_still_run_only_when_the_app_lists_them() {
        let stops = |tasks: Value| {
            let mut fields = json!({"hook_event_name": "Stop"});
            fields
                .as_object_mut()
                .unwrap()
                .extend(tasks.as_object().unwrap().clone());
            moment(fields)
        };
        let still = |still_running| Moment::Stops {
            held_before: false,
            still_running,
        };
        assert_eq!(stops(json!({})), still(None));
        assert_eq!(
            stops(json!({"background_tasks": []})),
            still(Some(Vec::new()))
        );
        assert_eq!(
            stops(json!({"background_tasks": [{"id": "b1", "type": "shell"}]})),
            still(Some(vec![String::from("b1")]))
        );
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
