#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use facts::{
    Checks, Ended, Event, Fact, Facts, Format, NAME_LIMIT_CHARS, NamedChecks, Sender, StartedBy,
    ToldOf, What, facts_of, read, read_with_what_it_was_told_of, skill_called_for_in,
};
use serde_json::{Value, json};

const CHECK: &str = "cargo xtask check";

#[derive(Default)]
struct Session {
    lines: Vec<String>,
    headless: bool,
}

impl Session {
    fn new() -> Session {
        Session::default()
    }

    fn line(mut self, kind: &str, fields: Value) -> Session {
        let n = self.lines.len();
        let mut line = json!({
            "type": kind,
            "uuid": format!("line-{n}"),
            "sessionId": "one",
            "timestamp": format!("2026-01-01T00:{:02}:{:02}Z", n / 60, n % 60),
            "isSidechain": false,
            "entrypoint": if self.headless { "sdk-cli" } else { "cli" },
            "cwd": "/w",
        });
        for (name, value) in fields.as_object().unwrap() {
            line[name] = value.clone();
        }
        self.lines.push(line.to_string());
        self
    }

    fn broken(mut self, line: &str) -> Session {
        self.lines.push(line.to_owned());
        self
    }

    fn typed(self, text: &str) -> Session {
        self.line("user", json!({"message": {"content": text}}))
    }

    fn reply(self, stop: &str, block: Value) -> Session {
        let id = format!("reply-{}", self.lines.len());
        self.line(
            "assistant",
            json!({"message": {"id": id, "model": "a-model", "stop_reason": stop, "content": [block]}}),
        )
    }

    fn answers(self) -> Session {
        self.reply("end_turn", json!({"type": "text", "text": "Done."}))
    }

    fn calls(self, tool: &str, input: Value) -> Session {
        let id = format!("call-{}", self.lines.len());
        self.reply(
            "tool_use",
            json!({"type": "tool_use", "id": id, "name": tool, "input": input}),
        )
    }

    fn result(self, fields: Value, about: Value) -> Session {
        let mut block =
            json!({"type": "tool_result", "tool_use_id": format!("call-{}", self.lines.len() - 1)});
        for (name, value) in fields.as_object().unwrap() {
            block[name] = value.clone();
        }
        self.line(
            "user",
            json!({"message": {"content": [block]}, "toolUseResult": about}),
        )
    }

    fn shell(self, command: &str, exit: i32) -> Session {
        let called = self.calls("Bash", json!({"command": command}));
        if exit == 0 {
            called.result(
                json!({"content": "out", "is_error": false}),
                json!({"stdout": "out", "stderr": "", "interrupted": false}),
            )
        } else {
            let said = format!("Exit code {exit}\nout");
            called.result(
                json!({"content": said, "is_error": true}),
                json!(format!("Error: {said}")),
            )
        }
    }

    fn run_check(self, said: &str) -> Session {
        self.calls("mcp__wf__run_check", json!({"check": "gate"}))
            .result(
                json!({"content": [{"type": "text", "text": said}]}),
                json!([]),
            )
    }

    fn asks_in(self, tree: &str, input: Value, said: &str) -> Session {
        self.calls("mcp__wf__run_check", input).result(
            json!({"content": [{"type": "text", "text": format!("About the work tree {tree}.\n{said}")}]}),
            json!([]),
        )
    }

    fn text(&self) -> String {
        self.lines.iter().map(|line| format!("{line}\n")).collect()
    }

    fn facts(&self) -> Facts {
        let facts = facts_of("one", self.text().as_bytes(), &named()).unwrap();
        for format in facts.formats.iter().flatten() {
            assert!(
                format.unknown.is_empty() || lists_something(format),
                "facts are unknown and nothing says why: {format:?}"
            );
        }
        facts
    }

    fn says(self, version: &str, stop: &str, content: Value) -> Session {
        let id = format!("reply-{}", self.lines.len());
        self.line(
            "assistant",
            json!({"version": version, "message": {
                "id": id, "model": "a-model", "stop_reason": stop, "content": content,
                "usage": {"input_tokens": 1, "output_tokens": 1}
            }}),
        )
    }

    fn lacking(&self, field: &str) -> u64 {
        let format = self.format();
        let times = format.lines_without_a_field.get(field);
        times.copied().unwrap_or_default()
    }

    fn checks(&self) -> Checks {
        self.facts().checks.unwrap()
    }

    fn format(&self) -> Format {
        let mut formats = self.facts().formats.unwrap();
        assert_eq!(formats.len(), 1, "{formats:?}");
        formats.remove(0)
    }

    fn ended(&self) -> Ended {
        self.facts().ended.unwrap()
    }

    fn events(&self) -> Vec<Event> {
        let mut events = Vec::new();
        read(self.text().as_bytes(), |event| events.push(event)).unwrap();
        events
    }
}

fn lists_something(format: &Format) -> bool {
    format.unreadable_lines > 0
        || [
            &format.new_kinds_of_line,
            &format.new_kinds_of_block,
            &format.lines_without_a_field,
        ]
        .iter()
        .any(|listed| !listed.is_empty())
}

fn named() -> NamedChecks {
    NamedChecks::new([CHECK.split(' ').map(String::from).collect()])
}

fn checks(passed: u64, failed: u64, unknown: u64) -> Checks {
    Checks {
        run: passed + failed + unknown,
        passed,
        failed,
        unknown,
    }
}

#[test]
fn a_session_gives_its_starter_its_calls_its_checks_and_its_end() {
    let facts = Session::new()
        .typed("add a greeting")
        .calls("Edit", json!({"file_path": "/w/a.txt"}))
        .result(
            json!({"content": "edited"}),
            json!({"filePath": "/w/a.txt"}),
        )
        .shell("echo hello > b.txt", 0)
        .shell("ls", 0)
        .shell(CHECK, 1)
        .shell(CHECK, 0)
        .answers()
        .facts();
    assert_eq!(facts.started_by, Some(StartedBy::Person));
    assert_eq!(facts.app, "claude-code");
    assert_eq!(facts.models, Some(vec![String::from("a-model")]));
    assert_eq!(facts.first_event, "2026-01-01T00:00:00Z".parse().ok());
    assert_eq!(facts.last_event, "2026-01-01T00:00:11Z".parse().ok());
    assert_eq!((facts.calls, facts.failed_calls), (Some(5), Some(1)));
    assert_eq!(facts.edits, Some(2));
    assert_eq!(facts.checks, Some(checks(1, 1, 0)));
    assert_eq!(facts.ended, Some(Ended::AfterAnAnswer));
    assert_eq!(facts.broken_lines, Some(0));
    assert_eq!((facts.guards, facts.guides), (None, None));
}

#[test]
fn a_check_that_ran_through_a_pipe_has_an_unknown_result_whatever_the_shell_said() {
    for exit in [0, 1] {
        for command in [
            "cargo xtask check | tail -5",
            "cargo xtask check 2>&1 | tee out.txt",
            "cd /w && cargo xtask check |& tail",
        ] {
            let session = Session::new().shell(command, exit);
            assert_eq!(session.checks(), checks(0, 0, 1), "{command}, exit {exit}");
        }
    }
}

#[test]
fn an_exit_that_is_not_the_checks_own_leaves_its_result_unknown() {
    for (command, exit) in [
        ("cargo xtask check; ls", 0),
        ("cargo xtask check || true", 0),
        ("cargo xtask check &", 0),
        ("cargo fmt && cargo xtask check", 1),
        (CHECK, 127),
        ("timeout 60 cargo xtask check", 124),
        (CHECK, 143),
    ] {
        let session = Session::new().shell(command, exit);
        assert_eq!(session.checks(), checks(0, 0, 1), "{command}, exit {exit}");
    }
    assert_eq!(
        Session::new()
            .shell("cargo fmt && cargo xtask check", 0)
            .checks(),
        checks(1, 0, 0)
    );
}

#[test]
fn a_shell_result_that_does_not_say_the_command_ran_to_its_end_is_no_pass() {
    for about in [
        json!({"stdout": "", "interrupted": true}),
        json!({"stdout": "", "interrupted": false, "backgroundTaskId": "b1"}),
        json!({"stdout": "", "interrupted": false, "returnCodeInterpretation": "No matches found"}),
        Value::Null,
    ] {
        let session = Session::new()
            .calls("Bash", json!({"command": CHECK}))
            .result(json!({"content": "", "is_error": false}), about.clone());
        assert_eq!(session.checks(), checks(0, 0, 1), "{about}");
    }
    let unanswered = Session::new().calls("Bash", json!({"command": CHECK}));
    assert_eq!(unanswered.checks(), checks(0, 0, 1));
}

#[test]
fn a_check_refused_before_it_ran_is_a_failed_call_and_no_run() {
    let facts = Session::new()
        .calls("Bash", json!({"command": CHECK}))
        .result(
            json!({"content": "PreToolUse:Bash hook error: use run_check", "is_error": true}),
            json!("Error"),
        )
        .facts();
    assert_eq!(facts.failed_calls, Some(1));
    assert_eq!(facts.checks, Some(checks(0, 0, 0)));
}

#[test]
fn a_run_asked_for_with_run_check_counts_once_however_often_it_was_waited_for() {
    let running = "the check gate is still running: it started at 2026-01-01T00:00:00Z";
    let session = Session::new()
        .run_check("the check gate has not started: no room")
        .run_check(running)
        .run_check(running)
        .run_check("the check gate passed. It ran 5s.")
        .run_check("the check gate was not run: it already passed on exactly these files")
        .run_check("the check gate failed: exit 1. It ran 5s.")
        .run_check("the check gate gave no verdict: could not run: exit 75. It ran 5s.");
    assert_eq!(session.checks(), checks(1, 1, 1));
    assert_eq!(session.run_check(running).checks(), checks(1, 1, 2));
}

#[test]
fn runs_of_one_check_on_two_work_trees_are_counted_apart() {
    let running = "the check gate is still running: it started at 2026-01-01T00:00:00Z";
    let passed = "the check gate passed. It ran 5s.";
    let here = || json!({"check": "gate"});
    let there = || json!({"check": "gate", "directory": "/second"});
    let both = || {
        Session::new()
            .asks_in("/first", here(), running)
            .asks_in("/second", there(), running)
    };
    let one = both().asks_in("/first", here(), passed);
    assert_eq!(one.checks(), checks(1, 0, 1));
    let needed_there = json!({"check": lane::ALL_NEEDED, "directory": "/second"});
    let failed = "Checks this change calls for: 1. Not all\n- the check gate failed: exit 1.";
    let two = one.asks_in("/second", needed_there, failed);
    assert_eq!(two.checks(), checks(1, 1, 0));

    let unanswered = both()
        .calls("mcp__wf__run_check", there())
        .calls("mcp__wf__run_check", here());
    assert_eq!(unanswered.checks(), checks(0, 0, 2));
    let first_unanswered =
        Session::new()
            .calls("mcp__wf__run_check", here())
            .asks_in("/first", here(), passed);
    assert_eq!(first_unanswered.checks(), checks(1, 0, 0));
}

#[test]
fn a_call_for_every_needed_check_counts_each_check_it_names_and_not_what_their_output_says() {
    let asks = |session: Session, said: &str| {
        session
            .calls("mcp__wf__run_check", json!({"check": lane::ALL_NEEDED}))
            .result(
                json!({"content": [{"type": "text", "text": said}]}),
                json!([]),
            )
    };
    let running = asks(
        Session::new(),
        "Checks this change calls for: 3. One is still running\n- the check lint passed. It ran 5s.\n- the check docs was not run: it already passed on exactly these files\n- the check gate is still running: it started at 2026-01-01T00:00:00Z\n- left, in this order: slow.",
    );
    assert_eq!(running.checks(), checks(1, 0, 1));
    let failed = asks(
        running,
        "Checks this change calls for: 3. Not all\n- the check gate failed: exit 1. It ran 9s.\n\nFrom the output of gate:\n- the check gate passed. It ran 5s.",
    );
    assert_eq!(failed.checks(), checks(1, 1, 0));
}

#[test]
fn a_check_that_never_started_is_no_run() {
    for said in [
        "the check gate gave no verdict and did not run: the build tools it uses gave no verdict",
        "the check gate has not started: the build tools it uses is still running: it started at 2026-01-01T00:00:00Z",
    ] {
        let session = Session::new().run_check(said);
        assert_eq!(session.checks(), checks(0, 0, 0), "{said}");
    }
}

#[test]
fn only_the_checks_the_factory_names_are_checks() {
    let session = Session::new()
        .shell("cargo test", 0)
        .shell("cargo xtask lint", 0)
        .shell("echo cargo xtask check", 0)
        .shell("grep -r 'cargo xtask check' .", 0)
        .shell("cargo xtask check --every-test", 0);
    assert_eq!(session.checks(), checks(1, 0, 0));
}

#[test]
fn how_a_session_ended_is_read_from_its_last_events() {
    let asked = || Session::new().typed("go on");
    let interrupted = json!({"message": {"content": [
        {"type": "text", "text": "[Request interrupted by user]"}
    ]}});
    let failed = json!({"isApiErrorMessage": true, "message": {
        "model": "<synthetic>", "stop_reason": "stop_sequence",
        "content": [{"type": "text", "text": "API Error: 529"}]
    }});
    let submit = json!({"outcome": "done", "report": "all of it"});
    for (session, ended) in [
        (asked(), Ended::StillOpen),
        (asked().answers(), Ended::AfterAnAnswer),
        (asked().answers().typed("and more"), Ended::StillOpen),
        (
            asked()
                .answers()
                .typed("<command-name>/exit</command-name>"),
            Ended::AfterAnAnswer,
        ),
        (asked().shell("ls", 0), Ended::StillOpen),
        (
            asked().reply("tool_use", json!({"type": "text", "text": "First I look."})),
            Ended::StillOpen,
        ),
        (
            asked().line("user", interrupted.clone()),
            Ended::Interrupted,
        ),
        (
            asked().line("user", interrupted).typed("go on").answers(),
            Ended::AfterAnAnswer,
        ),
        (
            asked().line("assistant", failed.clone()),
            Ended::OnAProviderError,
        ),
        (
            asked().line("system", json!({"subtype": "api_error"})),
            Ended::OnAProviderError,
        ),
        (
            asked().line("assistant", failed).answers(),
            Ended::AfterAnAnswer,
        ),
        (
            asked()
                .calls("mcp__wf__submit", submit.clone())
                .result(json!({"content": "recorded"}), json!([])),
            Ended::AfterAnAnswer,
        ),
        (
            asked()
                .calls("mcp__wf__submit", submit)
                .result(json!({"content": "no", "is_error": true}), json!("no")),
            Ended::StillOpen,
        ),
    ] {
        assert_eq!(session.ended(), ended, "{}", session.text());
    }
}

#[test]
fn a_broken_line_is_counted_and_the_rest_is_read() {
    let facts = Session::new()
        .typed("go on")
        .broken("{\"type\": \"assistant\", \"mess")
        .broken("{\"type\": \"user\"}")
        .broken("")
        .line("a-kind-of-line-not-known-yet", json!({}))
        .shell("ls", 0)
        .answers()
        .facts();
    assert_eq!(facts.broken_lines, Some(2));
    assert_eq!(facts.calls, Some(1));
    assert_eq!(facts.ended, Some(Ended::AfterAnAnswer));
}

#[test]
fn a_subagents_lines_are_marked_and_change_no_fact_of_its_session() {
    let alone = Session::new().typed("go on").shell("ls", 0).answers();
    let with_a_subagent = Session::new().typed("go on").shell("ls", 0).answers().line(
        "assistant",
        json!({"isSidechain": true, "message": {"model": "a-small-model", "content": [
            {"type": "tool_use", "id": "sub", "name": "Bash", "input": {"command": CHECK}}
        ]}}),
    );
    assert_eq!(with_a_subagent.facts(), alone.facts());
    let marked = with_a_subagent.events();
    assert_eq!(marked.iter().filter(|event| event.by_subagent).count(), 2);
}

#[test]
fn a_headless_session_was_started_by_a_program() {
    let mut session = Session::new();
    session.headless = true;
    let facts = session.typed("go on").answers().facts();
    assert_eq!(facts.started_by, Some(StartedBy::Program));
}

#[test]
fn a_transcript_becomes_typed_events() {
    let events: Vec<What> = Session::new()
        .typed("go on")
        .line(
            "assistant",
            json!({"message": {
                "id": "r1", "model": "a-model", "stop_reason": "tool_use",
                "usage": {"input_tokens": 3, "output_tokens": 4},
                "content": [{"type": "tool_use", "id": "c1", "name": "Bash", "input": {}}]
            }}),
        )
        .line(
            "user",
            json!({"message": {"content": [
                {"type": "tool_result", "tool_use_id": "c1", "is_error": true, "content": "Exit code 2\nno"}
            ]}}),
        )
        .line("system", json!({
                "subtype": "compact_boundary",
                "compactMetadata": {"trigger": "auto", "preTokens": 9000, "postTokens": 800}
            }))
        .line(
            "user",
            json!({"isCompactSummary": true, "message": {"content": "what went before"}}),
        )
        .typed("<task-notification>it ended</task-notification>")
        .events()
        .into_iter()
        .map(|event| event.what)
        .collect();
    let [
        What::Message {
            from: Sender::Person,
            text: typed,
        },
        What::Tokens {
            reply: Some(reply),
            used: Some(used),
            ..
        },
        What::Call { id: Some(id), .. },
        What::Result {
            call: Some(call),
            failed: true,
            refused: false,
            exit: Some(2),
            ..
        },
        What::Compaction {
            tokens_before: Some(9000),
            tokens_after: Some(800),
        },
        What::Message {
            from: Sender::Program,
            text: notified,
        },
    ] = events.as_slice()
    else {
        panic!("{events:#?}");
    };
    assert_eq!(notified, "<task-notification>it ended</task-notification>");
    assert_eq!((typed.as_str(), reply.as_str()), ("go on", "r1"));
    assert_eq!(id, call);
    assert_eq!((used.input_tokens, used.output_tokens), (Some(3), Some(4)));
}

#[test]
fn only_a_person_refuses_with_the_words_kept_for_a_person() {
    let refused = "The user doesn't want to proceed with this tool use. The tool use was rejected";
    let saying = "To tell you how to proceed, the user said:\n";
    let subagent = "Permission for this tool use was denied. The tool use was rejected (eg.).";
    let by_a_person = |said: &str| {
        let session = Session::new()
            .calls("Bash", json!({"command": "ls"}))
            .result(json!({"content": said, "is_error": true}), json!("Error"));
        let mut refusals = session
            .events()
            .into_iter()
            .filter_map(|event| match event.what {
                What::Result {
                    refused_by_a_person,
                    ..
                } => Some(refused_by_a_person.map(|refused| refused.reason)),
                _ => None,
            });
        refusals.next_back().unwrap()
    };
    let because = |reason: &str| Some(Some(reason.to_owned()));
    for (said, refusal) in [
        (format!("{refused}. STOP"), Some(None)),
        (
            format!("{refused}. {saying}use a branch"),
            because("use a branch"),
        ),
        (format!("{refused}. {saying} \n"), Some(None)),
        (
            format!(
                "{refused}. {saying}no\n\nNote: The user's next message may contain a correction or preference. Pay"
            ),
            because("no"),
        ),
        (format!("{subagent} The user said:\nno"), because("no")),
        (format!("{subagent} Try a different approach"), Some(None)),
        (
            format!(
                "{refused}. STOP. Correction to the text above: this call was stopped while running, not refused before it ran."
            ),
            None,
        ),
        (String::from("This command requires approval"), None),
        (String::from("PreToolUse:Bash hook error: no"), None),
        (String::from("Exit code 1"), None),
    ] {
        assert_eq!(by_a_person(&said), refusal, "{said}");
    }
}

fn with_calls_under_another_field(stop: Option<&str>, name: &str, content: Value) -> Session {
    let call = json!([{"type": "tool_use", "id": "c", "name": "Bash", "input": {"command": "ls"}}]);
    let mut message = json!({"id": "r", "model": "a-model", "content": content});
    message[name] = call;
    if let Some(stop) = stop {
        message["stop_reason"] = json!(stop);
    }
    let session = Session::new()
        .typed("go on")
        .line("assistant", json!({"version": "9.0.0", "message": message}));
    session.answers()
}

fn has_unknown_calls(session: &Session) {
    let facts = session.facts();
    let from_calls = (facts.calls, facts.failed_calls, facts.edits, facts.checks);
    assert_eq!(from_calls, (None, None, None, None), "{}", session.text());
    assert!(session.format().unknown.contains(&Fact::Calls));
}

#[test]
fn calls_that_wf_cannot_find_any_more_are_unknown_and_not_zero() {
    let text = json!([{"type": "text", "text": "I look."}]);
    has_unknown_calls(&with_calls_under_another_field(
        Some("tool_use"),
        "actions",
        text,
    ));
    has_unknown_calls(&with_calls_under_another_field(None, "actions", json!([])));
    has_unknown_calls(
        &with_calls_under_another_field(None, "content", json!([]))
            .line("assistant", json!({"message": {"id": "s", "blocks": []}})),
    );
    let called = json!({"type": "action", "id": "c", "name": "Bash", "input": {}});
    has_unknown_calls(&Session::new().typed("go on").reply("done", called));
    let unnamed = json!({"type": "tool_use", "id": "c", "tool": "Bash", "input": {}});
    has_unknown_calls(&Session::new().shell("ls", 0).reply("tool_use", unnamed));
    let result = json!([{"type": "tool_result", "tool_use_id": "nobody-saw-it"}]);
    has_unknown_calls(
        &Session::new()
            .shell("ls", 0)
            .answers()
            .line("user", json!({"message": {"content": result}})),
    );
    has_unknown_calls(&Session::new().typed("go on").line(
        "agent-turn",
        json!({"message": {"role": "assistant", "content": []}}),
    ));
}

#[test]
fn a_session_that_made_no_call_has_zero_calls() {
    let session = Session::new().typed("what is it?").answers();
    let facts = session.facts();
    assert_eq!((facts.calls, facts.failed_calls), (Some(0), Some(0)));
    assert_eq!(
        (facts.edits, facts.checks),
        (Some(0), Some(checks(0, 0, 0)))
    );
    assert_eq!(
        Session::new().typed("never mind").facts().calls,
        Some(0),
        "nothing says that a turn is missing"
    );
}

#[test]
fn a_new_kind_of_line_beside_intact_ones_is_listed_and_changes_no_fact() {
    let intact = || Session::new().typed("go on").shell(CHECK, 0);
    let known = intact().answers().facts();
    let with_a_new_kind = intact()
        .answers()
        .line("new-kind", json!({"text": "private"}));
    let mut facts = with_a_new_kind.facts();
    let format = with_a_new_kind.format();
    assert_eq!(format.new_kinds_of_line["new-kind"], 1);
    facts.formats.clone_from(&known.formats);
    assert_eq!(facts, known);
    let familiar = intact().answers().line("last-prompt", json!({}));
    assert_eq!(familiar.facts(), known);
}

#[test]
fn a_new_kind_of_block_beside_calls_is_listed_and_changes_no_fact() {
    let session = Session::new()
        .typed("go on")
        .shell("ls", 0)
        .reply("end_turn", json!({"type": "drawing", "text": "private"}));
    assert_eq!(session.facts().calls, Some(1));
    assert_eq!(session.format().new_kinds_of_block["assistant.drawing"], 1);
}

#[test]
fn a_session_without_readable_times_or_tokens_has_them_unknown() {
    let timeless = |kind, message: Value| {
        Session::new().line(
            kind,
            json!({"timestamp": null, "at": "2026", "message": message}),
        )
    };
    let session = timeless("assistant", json!({"content": "Done."}));
    let facts = session.facts();
    assert_eq!((facts.first_event, facts.last_event), (None, None));
    assert_eq!((facts.calls, facts.models, facts.ended), (None, None, None));
    let format = session.format();
    assert_eq!(format.lines_without_a_field["assistant.timestamp"], 1);
    assert!(format.unknown.contains(&Fact::Times));

    let used = |usage: Value| {
        let message = json!({"id": "r", "model": "a-model", "content": "Done.", "usage": usage});
        let session = Session::new().line("assistant", json!({"message": message}));
        session.format().unknown.contains(&Fact::Tokens)
    };
    assert!(!used(json!({"input_tokens": 1, "output_tokens": 0})));
    assert!(used(json!({"tokens_in": 1, "tokens_out": 2})));
}

#[test]
fn the_end_is_unknown_only_when_what_came_last_cannot_be_read() {
    let unread = json!({"message": {"id": "r"}});
    let last = Session::new()
        .typed("go on")
        .answers()
        .line("assistant", unread.clone());
    assert_eq!(last.facts().ended, None);
    let before = Session::new()
        .typed("go on")
        .line("assistant", unread)
        .answers();
    assert_eq!(before.facts().ended, Some(Ended::AfterAnAnswer));
}

#[test]
fn results_that_never_came_leave_only_the_failed_calls_unknown() {
    let session = Session::new()
        .typed("go on")
        .calls("Bash", json!({"command": "ls"}))
        .answers();
    let facts = session.facts();
    assert_eq!((facts.calls, facts.failed_calls), (Some(1), None));
    assert_eq!(
        session.format().unknown,
        [Fact::FailedCalls, Fact::Tokens].into()
    );
}

#[test]
fn a_session_that_went_on_in_a_new_version_is_judged_for_each() {
    let of = |version: &str, content: Value| {
        json!({"version": version, "message": {
            "id": version, "model": "a-model", "stop_reason": "tool_use", "content": content
        }})
    };
    let call = json!([{"type": "tool_use", "id": "c", "name": "Bash", "input": {}}]);
    let formats = Session::new()
        .line("assistant", of("1.0.0", call))
        .line("assistant", of("2.0.0", json!([])))
        .facts()
        .formats
        .unwrap();
    let unknown_calls: Vec<_> = formats
        .iter()
        .map(|format| {
            (
                format.version.as_deref(),
                format.unknown.contains(&Fact::Calls),
            )
        })
        .collect();
    assert_eq!(
        unknown_calls,
        [(Some("1.0.0"), false), (Some("2.0.0"), true)]
    );
}

#[test]
fn names_from_a_transcript_are_cut_and_hold_no_control_letters() {
    let long = format!("\u{1b}[31m{}", "x".repeat(500));
    let format = Session::new()
        .line(
            "user",
            json!({"version": long, "message": {"content": [{"type": long}]}}),
        )
        .line(&long, json!({}))
        .format();
    let cut = format!("??31m{}", "x".repeat(NAME_LIMIT_CHARS - 5));
    assert_eq!(format.version.as_ref(), Some(&cut));
    assert_eq!(format.new_kinds_of_line[&cut], 1);
    assert_eq!(format.new_kinds_of_block[&format!("user.{cut}")], 1);
}

#[test]
fn a_subagents_line_without_a_field_is_listed_and_makes_no_fact_unknown() {
    let session = Session::new()
        .typed("go on")
        .shell("ls", 0)
        .answers()
        .line("assistant", json!({"isSidechain": true, "message": {}}));
    assert_eq!(session.facts().calls, Some(1));
    assert_eq!(session.ended(), Ended::AfterAnAnswer);
    assert_eq!(
        session.format().lines_without_a_field["assistant.message.content"],
        1
    );
}

#[test]
fn a_reply_that_stopped_for_a_call_without_one_is_listed_once_however_many_lines_it_has() {
    let text = json!([{"type": "text", "text": "I look."}]);
    let moved = with_calls_under_another_field(Some("tool_use"), "actions", text);
    has_unknown_calls(&moved);
    assert_eq!(moved.lacking("assistant.tool_use"), 1);

    let part = |block: Value| {
        json!({"message": {
            "id": "r", "model": "a-model", "stop_reason": "tool_use", "content": [block]
        }})
    };
    let text = || part(json!({"type": "text", "text": "I look."}));
    let call = part(json!({"type": "tool_use", "id": "c", "name": "Read", "input": {}}));
    let split = Session::new()
        .line("assistant", text())
        .line("assistant", call)
        .line("assistant", text());
    assert_eq!(split.facts().calls, Some(1));
    assert_eq!(split.lacking("assistant.tool_use"), 0);
    let without = Session::new()
        .line("assistant", text())
        .line("assistant", text());
    has_unknown_calls(&without);
    assert_eq!(without.lacking("assistant.tool_use"), 1);
}

#[test]
fn a_field_that_a_fact_is_read_from_is_listed_when_it_is_missing() {
    let renamed = |from: &str, to: &str| {
        let mut session = Session::new()
            .typed("go on")
            .calls("Bash", json!({"command": "ls"}))
            .result(json!({"content": "out"}), json!([]))
            .says(
                "1.0.0",
                "end_turn",
                json!([{"type": "text", "text": "Done."}]),
            );
        for line in &mut session.lines {
            *line = line.replace(&format!("\"{from}\":"), &format!("\"{to}\":"));
        }
        session
    };
    for (from, field, unknown) in [
        ("model", "assistant.message.model", Fact::Models),
        ("usage", "assistant.message.usage", Fact::Tokens),
        (
            "input_tokens",
            "assistant.message.usage.input_tokens",
            Fact::Tokens,
        ),
        (
            "output_tokens",
            "assistant.message.usage.output_tokens",
            Fact::Tokens,
        ),
        ("tool_use_id", "user.tool_result.tool_use_id", Fact::Checks),
    ] {
        let session = renamed(from, "renamed");
        assert!(session.lacking(field) > 0, "{field}: {}", session.text());
        assert!(session.format().unknown.contains(&unknown), "{field}");
    }
    let unnamed =
        json!({"type": "tool_use", "ref": "c", "name": "Bash", "input": {"command": "ls"}});
    let result = json!([{"type": "tool_result", "tool_use_id": "c", "content": "out"}]);
    let session = Session::new()
        .reply("tool_use", unnamed)
        .line("user", json!({"message": {"content": result}}));
    has_unknown_calls(&session);
    assert_eq!(session.lacking("assistant.tool_use.id"), 1);
    assert_eq!(session.lacking("user.tool_result.tool_use"), 1);
}

#[test]
fn a_new_kind_of_line_or_a_cut_one_is_no_sign_of_a_turn() {
    let typed = || Session::new().typed("never mind");
    for session in [
        typed().line("new-kind", json!({"text": "private"})),
        typed().line("new-kind", json!({"message": "a status"})),
        typed().line(
            "new-kind",
            json!({"message": {"role": "user", "content": "hi"}}),
        ),
        typed().line("attachment", json!({})),
        typed().line("assistant", json!({"isSidechain": true, "message": {}})),
        typed().broken("{\"type\": \"new-ki"),
    ] {
        let facts = session.facts();
        assert_eq!(facts.calls, Some(0), "{}", session.text());
        assert_eq!(facts.ended, Some(Ended::StillOpen), "{}", session.text());
        assert_eq!(session.format().unknown, [].into(), "{}", session.text());
    }
}

#[test]
fn a_new_version_that_wrote_no_turn_leaves_the_facts_of_the_one_before() {
    let mut session = Session::new().typed("go on");
    for _ in 0..50 {
        session = session.shell(CHECK, 0);
    }
    let resumed = session
        .answers()
        .line(
            "attachment",
            json!({"version": "2.0.0", "attachment": {"type": "a-date"}}),
        )
        .line("new-kind", json!({"version": "2.0.0"}));
    let resumed = resumed.line(
        "assistant",
        json!({"version": "1.0.0", "isSidechain": true, "message": {}}),
    );
    let facts = resumed.facts();
    assert_eq!((facts.calls, facts.edits), (Some(50), Some(0)));
    assert_eq!(facts.checks, Some(checks(50, 0, 0)));
    assert_eq!(facts.models, Some(vec![String::from("a-model")]));
    assert_eq!(facts.ended, Some(Ended::AfterAnAnswer));
}

#[test]
fn lines_whose_kind_is_under_another_name_are_a_turn_when_they_hold_one() {
    let turn = json!({"type": null, "kind": "assistant", "message": {"role": "assistant"}});
    let session = Session::new().line("", turn);
    has_unknown_calls(&session);
    assert_eq!(session.facts().ended, None);
    assert_eq!(session.lacking("line.type"), 1);
}

#[test]
fn the_end_is_unknown_when_the_last_reply_ends_its_turn_in_words_that_cannot_be_read() {
    let new_block = json!([{"type": "output_text", "text": "Done."}]);
    let asked = || {
        Session::new()
            .typed("go on")
            .says("1", "end_turn", json!("Yes."))
            .typed("and more")
    };
    for content in [new_block.clone(), json!([])] {
        let last = asked().says("1", "end_turn", content.clone());
        assert_eq!(last.facts().ended, None, "{content}");
        assert_eq!(
            last.says("1", "end_turn", json!("Done.")).ended(),
            Ended::AfterAnAnswer
        );
        let goes_on = asked().says("1", "tool_use", content);
        assert_eq!(goes_on.ended(), Ended::StillOpen);
    }
    let prompt = asked()
        .says("1", "end_turn", json!("Done."))
        .line("user", json!({"message": {"content": new_block}}));
    assert_eq!(prompt.facts().ended, None);
}

#[test]
fn a_reply_that_answered_has_ended_whatever_else_it_holds() {
    let part = |block: Value| {
        json!({"message": {
            "id": "r", "model": "a-model", "stop_reason": "end_turn", "content": [block]
        }})
    };
    let text = || part(json!({"type": "text", "text": "Done."}));
    for other in [
        json!({"type": "drawing"}),
        json!({"type": "thinking", "thinking": ""}),
    ] {
        let after = Session::new()
            .line("assistant", text())
            .line("assistant", part(other.clone()));
        assert_eq!(after.ended(), Ended::AfterAnAnswer, "{other}");
        let before = Session::new()
            .line("assistant", part(other.clone()))
            .line("assistant", text());
        assert_eq!(before.ended(), Ended::AfterAnAnswer, "{other}");
    }
}

#[test]
fn a_submit_whose_result_cannot_be_matched_leaves_the_end_unknown() {
    let session = Session::new()
        .calls("mcp__wf__submit", json!({"outcome": "done"}))
        .result(json!({"tool_use_id": null, "for": "call-0"}), json!([]));
    assert_eq!(session.facts().ended, None);
    assert_eq!(session.facts().calls, Some(1));
}

#[test]
fn shell_calls_without_a_command_leave_edits_and_checks_unknown_and_calls_known() {
    let called = Session::new()
        .calls("Bash", json!({"script": CHECK}))
        .result(json!({"content": "out"}), json!([]))
        .answers();
    let facts = called.facts();
    assert_eq!((facts.calls, facts.failed_calls), (Some(1), Some(0)));
    assert_eq!((facts.edits, facts.checks), (None, None));
    assert_eq!(called.lacking("assistant.Bash.input.command"), 1);

    let never_ran = "<tool_use_error>InputValidationError: command is missing</tool_use_error>";
    let refused = Session::new()
        .calls("Bash", json!({}))
        .result(json!({"content": never_ran, "is_error": true}), json!("no"))
        .answers();
    let facts = refused.facts();
    assert_eq!((facts.calls, facts.failed_calls), (Some(1), Some(1)));
    assert_eq!(
        (facts.edits, facts.checks),
        (Some(0), Some(checks(0, 0, 0)))
    );
    assert_eq!(refused.lacking("assistant.Bash.input.command"), 0);
}

#[test]
fn the_time_of_a_hook_is_read_only_where_it_ran_before_a_call() {
    let hook = |event: &str| {
        json!({"attachment": {
            "type": "hook_success", "hookEvent": event, "toolUseID": "call-1",
            "command": "a hook", "durationMs": 40
        }})
    };
    let events = Session::new()
        .line("attachment", hook("SessionStart"))
        .line("attachment", hook("PreToolUse"))
        .events();
    let what: Vec<What> = events.into_iter().map(|event| event.what).collect();
    let answered = What::HookAnswered {
        call: Some(String::from("call-1")),
        command: String::from("a hook"),
        took: wf::SignedDuration::from_millis(40),
    };
    assert_eq!(what, [answered]);
}

#[test]
fn a_session_is_told_of_skills_and_agents_in_each_shape_the_app_wrote_and_an_odd_one_breaks_no_line()
 {
    let attached = [
        json!({"type": "skill_listing", "names": ["ship", "a:b"], "content": "- other: No."}),
        json!({"type": "skill_listing", "content": "- tidy: Tidy up: all of it.\n- bare\n  more"}),
        json!({"type": "agent_listing_delta", "addedTypes": ["finder"], "removedTypes": []}),
        json!({"type": "skill_listing", "names": 3}),
        json!({"type": "agent_listing_delta", "addedTypes": "finder"}),
        json!({"type": "date_change"}),
    ];
    let session = attached.into_iter().fold(Session::new(), |session, told| {
        session.line("attachment", json!({"attachment": told}))
    });
    let mut told_of = ToldOf::default();
    let text = session.lines.join("\n");
    let broken = read_with_what_it_was_told_of(
        text.as_bytes(),
        |_| {},
        |told| {
            told_of.skills.extend(told.skills);
            told_of.agents.extend(told.agents);
        },
    )
    .unwrap();
    assert_eq!(broken, 0);
    assert_eq!(
        told_of,
        ToldOf {
            skills: ["ship", "a:b", "tidy", "bare"].map(String::from).into(),
            agents: ["finder"].map(String::from).into(),
        }
    );
}

#[test]
fn a_message_calls_for_a_skill_only_where_it_starts_with_its_name() {
    let by_the_app = "<command-message>ship</command-message>\n<command-name>/ship</command-name>";
    for (message, skill) in [
        ("/ship", Some("ship")),
        ("  /a:b now please", Some("a:b")),
        (by_the_app, Some("ship")),
        ("Please /ship it", None),
        ("See <command-name>/ship</command-name>", None),
        ("/ ship", None),
        ("", None),
    ] {
        assert_eq!(skill_called_for_in(message), skill, "{message}");
    }
}
