#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use facts::codex::{self, NotRead};
use facts::{Checks, Ended, Event, Facts, NamedChecks, Sender, StartedBy, Usage, What, facts_of};
use serde_json::{Value, json};

const CHECK: &str = "cargo xtask check";
const PARENT: &str = "the-parent";
const SUBAGENT: &str = "the-subagent";

#[derive(Clone)]
struct History {
    lines: Vec<Value>,
    thread: &'static str,
    total: [u64; 3],
}

fn usage([input, cached, output]: [u64; 3]) -> Value {
    json!({
        "input_tokens": input, "cached_input_tokens": cached, "cache_write_input_tokens": 0,
        "output_tokens": output, "reasoning_output_tokens": 0, "total_tokens": input + output,
    })
}

fn time(second: usize) -> String {
    format!("2026-01-01T00:{:02}:{:02}Z", second / 60, second % 60)
}

fn meta(thread: &str, more: Value) -> Value {
    let mut payload = json!({
        "id": thread, "session_id": PARENT, "cwd": "/w", "source": "cli", "thread_source": "user",
    });
    for (name, value) in more.as_object().unwrap() {
        payload[name] = value.clone();
    }
    payload
}

impl History {
    fn empty(thread: &'static str) -> History {
        History {
            lines: Vec::new(),
            thread,
            total: [0; 3],
        }
    }

    fn of(source: &str) -> History {
        History::empty(PARENT).line("session_meta", meta(PARENT, json!({"source": source})))
    }

    fn new() -> History {
        History::of("cli").turn()
    }

    fn of_a_subagent(copied: &History, more: Value) -> History {
        let mut about = json!({
            "source": {"subagent": {"thread_spawn": {}}},
            "parent_thread_id": PARENT, "thread_source": "subagent",
        });
        for (name, value) in more.as_object().unwrap() {
            about[name] = value.clone();
        }
        let mut history =
            History::empty(SUBAGENT).line("session_meta", meta(SUBAGENT, about.clone()));
        for line in &copied.lines {
            let kind = line["type"].as_str().unwrap();
            history = history.line(kind, line["payload"].clone());
        }
        history
    }

    fn at(mut self, second: usize, kind: &str, payload: Value) -> History {
        self.lines.push(json!({
            "timestamp": time(second), "ordinal": self.lines.len(),
            "type": kind, "payload": payload,
        }));
        self
    }

    fn line(self, kind: &str, payload: Value) -> History {
        let second = self.lines.len();
        self.at(second, kind, payload)
    }

    fn event(self, kind: &str, more: Value) -> History {
        let mut payload = more;
        payload["type"] = json!(kind);
        self.line("event_msg", payload)
    }

    fn turn(self) -> History {
        self.event("task_started", json!({}))
            .line("turn_context", json!({"cwd": "/w", "model": "a-model"}))
    }

    fn item(self, item: Value) -> History {
        let thread = self.thread;
        self.event("item_completed", json!({"thread_id": thread, "item": item}))
    }

    fn asked(self, text: &str) -> History {
        self.item(
            json!({"type": "UserMessage", "id": "u", "content": [{"type": "text", "text": text}]}),
        )
    }

    fn says(self, phase: &str, text: &str) -> History {
        self.item(json!({
            "type": "AgentMessage", "id": "a", "phase": phase,
            "content": [{"type": "Text", "text": text}],
        }))
    }

    fn answers(self) -> History {
        self.says("final_answer", "Done.")
            .event("task_complete", json!({"last_agent_message": "Done."}))
    }

    fn script(self) -> History {
        self.line(
            "response_item",
            json!({"type": "custom_tool_call", "call_id": "s", "name": "exec", "input": "a script"}),
        )
    }

    fn ran(self, command: &str, exit: i32) -> History {
        let id = format!("ran-{}", self.lines.len());
        self.item(json!({
            "type": "CommandExecution", "id": id, "command": ["/bin/zsh", "-lc", command],
            "cwd": "file:///w", "source": "unified_exec_startup",
            "status": if exit == 0 { "completed" } else { "failed" },
            "exit_code": exit, "aggregated_output": "out",
        }))
    }

    fn counts(mut self, more: [u64; 3]) -> History {
        for (total, more) in self.total.iter_mut().zip(more) {
            *total += more;
        }
        let info = json!({"total_token_usage": usage(self.total), "last_token_usage": usage(more)});
        self.event("token_count", json!({"info": info}))
    }

    fn text(&self) -> String {
        self.lines.iter().map(|line| format!("{line}\n")).collect()
    }

    fn facts(&self) -> Facts {
        codex::facts_of(PARENT, self.text().as_bytes(), &named()).unwrap()
    }

    fn read(&self) -> (Vec<Event>, NotRead) {
        let mut events = Vec::new();
        let not_read = codex::read(self.text().as_bytes(), |event| events.push(event)).unwrap();
        (events, not_read)
    }

    fn events(&self) -> Vec<Event> {
        self.read().0
    }
}

fn named() -> NamedChecks {
    NamedChecks::new([CHECK.split(' ').map(String::from).collect()])
}

fn commands(events: &[Event]) -> Vec<&str> {
    let command = |event| match event {
        &Event {
            what: What::Call { ref input, .. },
            ..
        } => input["command"].as_str(),
        _ => None,
    };
    events.iter().filter_map(command).collect()
}

fn tokens(events: &[Event]) -> [u64; 3] {
    let used = events.iter().filter_map(|event| match &event.what {
        What::Tokens { used, .. } => used.as_ref(),
        _ => None,
    });
    used.fold([0; 3], |[input, cached, output], used: &Usage| {
        [
            input + used.input_tokens.unwrap(),
            cached + used.cache_read_input_tokens.unwrap(),
            output + used.output_tokens.unwrap(),
        ]
    })
}

#[test]
fn a_script_that_ran_two_commands_is_two_calls_with_their_own_results() {
    let history = History::new()
        .asked("go on")
        .script()
        .ran("ls", 0)
        .ran("cargo xtask check", 1)
        .answers();
    let facts = history.facts();
    assert_eq!((facts.calls, facts.failed_calls), (Some(2), Some(1)));
    let events = history.events();
    assert_eq!(commands(&events), ["ls", CHECK]);
    let exits: Vec<Option<i32>> = events
        .iter()
        .filter_map(|event| match event.what {
            What::Result { exit, .. } => Some(exit),
            _ => None,
        })
        .collect();
    assert_eq!(exits, [Some(0), Some(1)]);
}

#[test]
fn a_subagents_file_adds_only_what_the_subagent_did_however_its_own_part_is_told_apart() {
    let parent = History::new()
        .asked("go on")
        .ran("ls", 0)
        .counts([100, 40, 10]);
    let copied = parent.lines.len() + 1;
    for about in [json!({"subagent_history_start_ordinal": copied}), json!({})] {
        for goes_on_from_the_parents_total in [true, false] {
            let mut subagent = History::of_a_subagent(&parent, about.clone());
            if goes_on_from_the_parents_total {
                subagent.total = parent.total;
            }
            let subagent = subagent
                .event("thread_settings_applied", json!({"thread_id": SUBAGENT}))
                .turn()
                .asked("look around")
                .ran("pwd", 0)
                .counts([200, 100, 5])
                .counts([10, 0, 1])
                .answers();
            let own = subagent.events();
            assert_eq!(commands(&own), ["pwd"], "{about}");
            assert_eq!(tokens(&own), [110, 100, 6], "{about}");
            for event in &own {
                assert!(event.by_subagent, "{event:?}");
                assert_eq!(event.subagent.as_deref(), Some(SUBAGENT));
            }
            let both = [parent.events(), own].concat();
            assert_eq!(commands(&both), ["ls", "pwd"]);
            assert_eq!(tokens(&both), [170, 140, 16]);
        }
    }
}

#[test]
fn tokens_equal_the_last_running_total() {
    let history = History::new()
        .counts([100, 40, 10])
        .counts([0, 0, 0])
        .counts([150, 100, 20]);
    assert_eq!(tokens(&history.events()), [110, 140, 30]);
}

#[test]
fn an_aborted_turn_ends_the_session_as_interrupted_also_when_a_command_it_killed_ends_later() {
    let aborted = History::new()
        .asked("go on")
        .event("turn_aborted", json!({"reason": "interrupted"}));
    assert_eq!(aborted.facts().ended, Some(Ended::Interrupted));
    let killed = aborted.clone().ran("sleep 9", 137).counts([1, 0, 1]);
    assert_eq!(killed.facts().ended, Some(Ended::Interrupted));
    assert_eq!(killed.facts().calls, Some(1));
    let resumed = aborted.turn().asked("and now").answers();
    assert_eq!(resumed.facts().ended, Some(Ended::AfterAnAnswer));
}

#[test]
fn how_a_session_ended_is_read_from_its_last_turn() {
    let asked = || History::new().asked("go on");
    let failed = json!({"error": {"message": "overloaded", "codex_error_info": "x"}});
    for (history, ended) in [
        (asked(), Ended::StillOpen),
        (
            asked().says("commentary", "First I look."),
            Ended::StillOpen,
        ),
        (asked().answers().counts([1, 0, 1]), Ended::AfterAnAnswer),
        (asked().answers().ran("make", 0), Ended::AfterAnAnswer),
        (
            asked().says("final_answer", "Well").ran("ls", 0),
            Ended::StillOpen,
        ),
        (asked().answers().turn().asked("more"), Ended::StillOpen),
        (
            asked().event("task_complete", failed),
            Ended::OnAProviderError,
        ),
    ] {
        assert_eq!(history.facts().ended, Some(ended), "{}", history.text());
    }
}

#[test]
fn an_item_of_an_unknown_type_is_counted_and_stops_nothing() {
    let history = History::new()
        .asked("go on")
        .item(json!({"type": "Telepathy", "id": "t", "thought": 7}))
        .item(json!({"type": "Extension", "id": "e", "kind": "telepathy"}))
        .item(json!({"type": "Reasoning", "id": "r"}))
        .item(json!({"type": "CommandExecution", "id": "without a command"}))
        .line("a-kind-of-line-not-known-yet", json!({}))
        .ran("ls", 0)
        .answers();
    let facts = history.facts();
    assert_eq!(facts.unknown_items, Some(2));
    assert_eq!(facts.broken_lines, Some(1));
    assert_eq!(facts.calls, Some(1));
    assert_eq!(facts.ended, Some(Ended::AfterAnAnswer));
    assert!(
        facts
            .in_words()
            .contains("2 items of a kind wf does not know")
    );
}

#[test]
fn edits_server_calls_searches_subagents_and_compactions_are_items() {
    let events = History::new()
        .item(json!({
            "type": "FileChange", "id": "1", "status": "declined",
            "changes": {"/w/a.txt": {"type": "add", "content": "a"}},
        }))
        .item(json!({
            "type": "McpToolCall", "id": "2", "server": "wf", "tool": "run_check",
            "arguments": {"check": "gate"}, "status": "completed",
            "result": {"content": [{"type": "text", "text": "no"}], "isError": true},
        }))
        .item(json!({
            "type": "McpToolCall", "id": "3", "server": "wf", "tool": "submit",
            "arguments": {}, "status": "failed", "error": {"message": "gone"},
        }))
        .item(json!({"type": "Extension", "id": "4", "kind": "web.search", "query": "q"}))
        .item(json!({"type": "SubAgentActivity", "id": "5", "kind": "started", "agent_thread_id": "s"}))
        .item(json!({"type": "SubAgentActivity", "id": "6", "kind": "completed"}))
        .item(json!({"type": "ContextCompaction", "id": "7"}))
        .events();
    let short: Vec<String> = events
        .into_iter()
        .map(|event| match event.what {
            What::Call { tool, .. } => tool,
            What::Result {
                failed,
                refused,
                said,
                ..
            } => format!("failed {failed}, refused {refused}: {said}"),
            What::Compaction { .. } => String::from("compaction"),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        short,
        [
            "Edit",
            "failed true, refused true: ",
            "mcp__wf__run_check",
            "failed true, refused false: no",
            "mcp__wf__submit",
            "failed true, refused false: gone",
            "WebSearch",
            "failed false, refused false: ",
            "Agent",
            "failed false, refused false: ",
            "compaction",
        ]
    );
}

#[test]
fn a_session_run_with_exec_was_started_by_a_program_and_no_person_typed_in_it() {
    let sender = |history: &History| match &history.events()[0].what {
        What::Message { from, text } => (*from, text.clone()),
        other => panic!("{other:?}"),
    };
    let headless = History::of("exec").turn().asked("go on");
    assert_eq!(headless.facts().started_by, Some(StartedBy::Program));
    assert_eq!(sender(&headless).0, Sender::Program);
    let in_an_editor =
        History::new().asked("# Context from my IDE setup:\na.rs\n## My request for Codex:\ngo on");
    assert_eq!(in_an_editor.facts().started_by, Some(StartedBy::Person));
    assert_eq!(
        sender(&in_an_editor),
        (Sender::Person, String::from("go on"))
    );
}

fn in_claude_code(second: usize, kind: &str, fields: Value) -> String {
    let mut line = json!({
        "type": kind, "uuid": format!("line-{second}"), "sessionId": PARENT,
        "timestamp": time(second), "entrypoint": "cli", "cwd": "/w",
    });
    for (name, value) in fields.as_object().unwrap() {
        line[name] = value.clone();
    }
    format!("{line}\n")
}

fn the_task_in_claude_code() -> Facts {
    let reply = |second: usize, stop: &str, block: Value| {
        let message = json!({
            "id": format!("r{second}"), "model": "another-model",
            "stop_reason": stop, "content": [block],
        });
        in_claude_code(second, "assistant", json!({"message": message}))
    };
    let call = |second: usize, tool: &str, input: Value| {
        let block = json!({"type": "tool_use", "id": "c", "name": tool, "input": input});
        reply(second, "tool_use", block)
    };
    let result = |second: usize, said: &str, failed: bool, about: Value| {
        let block = json!({
            "type": "tool_result", "tool_use_id": "c", "is_error": failed, "content": said,
        });
        let fields = json!({"message": {"content": [block]}, "toolUseResult": about});
        in_claude_code(second, "user", fields)
    };
    let ended = json!({"stdout": "out", "stderr": "", "interrupted": false});
    let transcript = [
        in_claude_code(0, "user", json!({"message": {"content": "add a greeting"}})),
        call(1, "Edit", json!({"file_path": "/w/a.txt"})),
        result(2, "edited", false, json!({"filePath": "/w/a.txt"})),
        call(3, "Bash", json!({"command": "echo hello > b.txt"})),
        result(4, "out", false, ended.clone()),
        call(5, "Bash", json!({"command": CHECK})),
        result(6, "Exit code 1\nout", true, json!("Error: Exit code 1")),
        call(7, "Bash", json!({"command": CHECK})),
        result(8, "out", false, ended),
        call(9, "mcp__wf__run_check", json!({"check": "gate"})),
        result(10, "the check gate passed. It ran 5s.", false, json!([])),
        reply(11, "end_turn", json!({"type": "text", "text": "Done."})),
    ];
    facts_of(PARENT, transcript.concat().as_bytes(), &named()).unwrap()
}

fn the_task_in_codex() -> Facts {
    let item = |history: History, second: usize, item: Value| {
        history.at(
            second,
            "event_msg",
            json!({"type": "item_completed", "thread_id": PARENT, "item": item}),
        )
    };
    let ran = |id: &str, command: &str, exit: i32| {
        json!({
            "type": "CommandExecution", "id": id, "command": ["/bin/zsh", "-lc", command],
            "cwd": "file:///w", "status": if exit == 0 { "completed" } else { "failed" },
            "exit_code": exit, "aggregated_output": "out",
        })
    };
    let steps = [
        (
            0,
            json!({"type": "UserMessage", "content": [{"type": "text", "text": "add a greeting"}]}),
        ),
        (
            2,
            json!({
                "type": "FileChange", "id": "1", "status": "completed",
                "changes": {"/w/a.txt": {"type": "update", "unified_diff": "+hi"}},
            }),
        ),
        (4, ran("2", "echo hello > b.txt", 0)),
        (6, ran("3", CHECK, 1)),
        (8, ran("4", CHECK, 0)),
        (
            10,
            json!({
                "type": "McpToolCall", "id": "5", "server": "wf", "tool": "run_check",
                "arguments": {"check": "gate"}, "status": "completed",
                "result": {"content": [{"type": "text", "text": "the check gate passed. It ran 5s."}]},
            }),
        ),
        (
            11,
            json!({
                "type": "AgentMessage", "phase": "final_answer",
                "content": [{"type": "Text", "text": "Done."}],
            }),
        ),
    ];
    let info = json!({"total_token_usage": usage([5, 0, 1]), "last_token_usage": usage([5, 0, 1])});
    steps
        .into_iter()
        .fold(History::new(), |history, (second, step)| {
            item(history, second, step)
        })
        .at(
            11,
            "event_msg",
            json!({"type": "token_count", "info": info}),
        )
        .at(12, "event_msg", json!({"type": "task_complete"}))
        .facts()
}

#[test]
fn one_task_has_equal_facts_in_both_apps_apart_from_app_and_model() {
    let codex = the_task_in_codex();
    assert_eq!(codex.app, "codex");
    assert_eq!(codex.models, Some(vec![String::from("a-model")]));
    assert_eq!((codex.calls, codex.edits), (Some(5), Some(2)));
    let checks = Checks {
        run: 3,
        passed: 2,
        failed: 1,
        unknown: 0,
    };
    assert_eq!(codex.checks, Some(checks));
    let claude_code = the_task_in_claude_code();
    let but_for_app_and_model = Facts {
        app: claude_code.app.clone(),
        models: claude_code.models.clone(),
        formats: claude_code.formats.clone(),
        ..codex
    };
    assert_eq!(but_for_app_and_model, claude_code);
}
