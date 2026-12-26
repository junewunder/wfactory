#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use facts::{Checks, Ended, Event, Facts, NamedChecks, Sender, StartedBy, What, facts_of, read};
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
        facts_of("one", self.text().as_bytes(), &named()).unwrap()
    }

    fn checks(&self) -> Checks {
        self.facts().checks.unwrap()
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
        .line("system", json!({"subtype": "compact_boundary"}))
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
        What::Compaction,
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
