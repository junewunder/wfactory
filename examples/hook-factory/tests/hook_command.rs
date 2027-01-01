#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use test_services::command_in_world;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn command(&self, state_dir: &Path, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", state_dir)
            .env("HOOK_HANDLERS", "greets,breaks,guards,counts,tells")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn guarded(&self) -> Command {
        let mut hook = self.hook();
        hook.env_remove("HOOK_HANDLERS").env("HOOK_GUARDS", "1");
        hook
    }

    fn hook(&self) -> Command {
        self.command(&self.state_dir(), &["hook", "claude-code"])
    }

    fn hook_of_codex(&self) -> Command {
        self.command(&self.state_dir(), &["hook", "codex"])
    }

    fn hook_of(&self, handlers: &str) -> Command {
        let mut hook = self.hook();
        hook.env("HOOK_HANDLERS", handlers)
            .env("HOOK_LIMIT_MS", "1000");
        hook
    }

    fn started_and_gone(&self) -> usize {
        let started = std::fs::read_to_string(self.state_dir().join("started")).unwrap();
        for pid in started.lines() {
            assert!(
                !Path::new("/proc").join(pid).exists(),
                "process {pid} is left"
            );
        }
        started.lines().count()
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        let log = answer(
            self.command(&self.state_dir(), &["log", "--json", "--limit", "10000"]),
            "",
        );
        let rows: Vec<Value> = String::from_utf8(log.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        rows.into_iter()
            .flat_map(|row| match row {
                Value::Array(rows) => rows,
                row => vec![row],
            })
            .filter(|row| row["name"] == name)
            .collect()
    }

    fn handlers_logged(&self, name: &str) -> Vec<String> {
        self.logged(name)
            .iter()
            .map(|row| row["fields"]["handler"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn answer(mut command: Command, input: &str) -> Output {
    let mut child = command.spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    output
}

fn told(command: Command, input: &Value) -> Value {
    let output = answer(command, &input.to_string());
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

fn at(event: &str, fields: Value) -> Value {
    let mut input = json!({"session_id": "s1", "cwd": "/repo", "hook_event_name": event});
    input
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    input
}

fn before(command: &str) -> Value {
    at(
        "PreToolUse",
        json!({"tool_name": "Bash", "tool_input": {"command": command}}),
    )
}

fn stop(held_before: bool) -> Value {
    at("Stop", json!({"stop_hook_active": held_before}))
}

#[test]
fn with_no_handler_every_moment_is_quiet_and_quick_and_a_lanes_leaves_no_state_directory() {
    let world = World::new();
    let start = at("SessionStart", json!({"source": "startup"}));
    let unhandled = |in_a_lane: bool, input: &Value| {
        let mut hook = world.hook();
        hook.env_remove("HOOK_HANDLERS");
        if in_a_lane {
            hook.env("WF_UNIT", "7");
        }
        let output = answer(hook, &input.to_string());
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
    };
    unhandled(true, &start);
    assert_eq!(std::fs::read_dir(world.dir.path()).unwrap().count(), 0);
    for input in [
        start,
        at("UserPromptSubmit", json!({"prompt": "hello"})),
        before("true"),
        at(
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_input": {}}),
        ),
        stop(false),
    ] {
        let mut quickest = Duration::MAX;
        for _ in 0..40 {
            #[expect(
                clippy::disallowed_methods,
                reason = "the test measures how long the command takes"
            )]
            let began = Instant::now();
            unhandled(false, &input);
            quickest = quickest.min(began.elapsed());
            if quickest <= Duration::from_millis(50) {
                break;
            }
        }
        assert!(
            quickest <= Duration::from_millis(50),
            "{input} took {quickest:?} at best"
        );
    }
}

#[test]
fn codex_gets_json_also_when_nobody_has_anything_to_say_or_its_input_cannot_be_read() {
    let world = World::new();
    let silent = || {
        let mut hook = world.hook_of_codex();
        hook.env_remove("HOOK_HANDLERS");
        hook
    };
    let mut in_a_lane = silent();
    in_a_lane.env("WF_UNIT", "7");
    assert_eq!(told(in_a_lane, &stop(false)), json!({}));
    assert_eq!(told(silent(), &stop(false)), json!({}));
    assert_eq!(told(silent(), &json!("no moment")), json!({}));
    let mut has_nothing_to_say = world.hook_of_codex();
    has_nothing_to_say.env("HOOK_HANDLERS", "guards,sleeps");
    assert_eq!(told(has_nothing_to_say, &stop(false)), json!({}));
}

#[test]
fn a_handlers_refusal_and_text_reach_codex_as_they_reach_claude_code() {
    let world = World::new();
    let heard = |mut hook: Command, input: &Value| {
        hook.env("HOOK_HANDLERS", "greets,guards,counts");
        told(hook, input)
    };
    for input in [before("forbidden"), stop(false)] {
        let codex = heard(world.hook_of_codex(), &input);
        assert_eq!(codex, heard(world.hook(), &input));
        assert!(codex.to_string().contains("greets s1"), "{codex}");
    }
    let refused = heard(world.hook_of_codex(), &before("forbidden"));
    assert_eq!(refused["hookSpecificOutput"]["permissionDecision"], "deny");
}

#[test]
fn a_guard_on_a_path_stops_a_codex_patch_that_names_it_after_another_file() {
    let world = World::new();
    let patch = "*** Begin Patch\n*** Add File: src/a.rs\n+a\n*** Delete File: generated/b.rs\n*** End Patch";
    let mut hook = world.hook_of_codex();
    hook.env_remove("HOOK_HANDLERS").env("HOOK_GUARDS", "1");
    let call = json!({"tool_name": "apply_patch", "tool_input": {"command": patch}});
    let heard = told(hook, &at("PreToolUse", call));
    let warned = heard["hookSpecificOutput"]["additionalContext"].as_str();
    assert!(
        warned.is_some_and(|text| text.contains("The next build writes this file again.")),
        "{heard}"
    );
}

#[test]
fn every_handler_is_heard_in_order_though_one_fails_and_the_log_names_it() {
    let world = World::new();
    let mut hook = world.hook();
    hook.env("WF_UNIT", "7")
        .env("WF_ATTEMPT", "2")
        .env("WF_EFFECT", "9");
    assert_eq!(
        told(hook, &before("forbidden")),
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": "greets s1 of unit Some(7)\n\ncounts 0 units",
                "permissionDecision": "deny",
                "permissionDecisionReason": "Bash may not run that",
            }
        })
    );
    let log = world.command(&world.state_dir(), &["log", "--unit", "7", "--json"]);
    let log = String::from_utf8(answer(log, "").stdout).unwrap();
    assert!(
        log.contains("hook.failed") && log.contains("breaks") && log.contains("planner"),
        "{log}"
    );
}

#[test]
fn a_stop_is_held_once_with_one_message_and_the_person_is_told_each_time() {
    let world = World::new();
    assert_eq!(
        told(world.hook(), &stop(false)),
        json!({
            "systemMessage": "the session stops",
            "decision": "block",
            "reason": "greets s1 of unit None\n\ncounts 0 units",
        })
    );
    assert_eq!(
        told(world.hook(), &stop(true)),
        json!({"systemMessage": "the session stops"})
    );
}

#[test]
fn a_refusal_holds_a_stop_as_often_as_the_factory_says_and_a_word_to_the_agent_holds_it_once() {
    let world = World::new();
    let held = |at_most: Option<&str>, held_before: bool| {
        let mut hook = world.hook_of("greets,holds");
        if let Some(times) = at_most {
            hook.env("HOOK_REFUSES_A_STOP_AT_MOST", times);
        }
        let output = answer(hook, &stop(held_before).to_string());
        let said: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        said["reason"].clone()
    };
    let both = json!("greets s1 of unit None\n\nthe lamp is still broken");
    let refused = json!("the lamp is still broken");
    for _ in 0..2 {
        assert_eq!(held(Some("3"), false), both);
        assert_eq!(held(Some("3"), true), refused);
        assert_eq!(held(Some("3"), true), refused);
        assert_eq!(held(Some("3"), true), Value::Null);
    }
    assert_eq!(held(None, false), both);
    assert_eq!(held(None, true), Value::Null);
}

#[test]
fn an_agent_hears_once_which_part_of_wf_does_what_it_just_made_by_hand() {
    let world = World::new();
    let kept = "fn kept(dir: &Path, text: &str) -> PathBuf { dir.join(sha1_hex(text)) }";
    let written = |file: &str| {
        let input = json!({"file_path": file, "content": kept});
        at(
            "PostToolUse",
            json!({"tool_name": "Write", "tool_input": input, "tool_response": {}}),
        )
    };
    let ran = |command: &str| {
        at(
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_input": {"command": command}, "tool_response": {}}),
        )
    };
    let hears = |input: &Value, drops: bool| {
        let mut hook = world.hook();
        hook.env_remove("HOOK_HANDLERS");
        if drops {
            hook.env("HOOK_DROPS_WHAT_WF_HAS", "1");
        }
        let output = answer(hook, &input.to_string());
        let said: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        said.pointer("/hookSpecificOutput/additionalContext")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    assert_eq!(hears(&written("src/kept.rs"), true), None);
    assert_eq!(hears(&written("docs/kept.md"), false), None);
    let told = hears(&written("src/kept.rs"), false).unwrap();
    assert!(told.contains("`wf::Cache`"), "{told}");
    assert_eq!(hears(&written("src/more.rs"), false), None);
    let limited = ran("systemd-run --user --scope -p MemoryMax=8G ./lift");
    let told = hears(&limited, false).unwrap();
    assert!(told.contains("`job start --help`"), "{told}");
    assert_eq!(hears(&limited, false), None);
    let mut in_a_lane = world.hook();
    in_a_lane.env_remove("HOOK_HANDLERS").env("WF_UNIT", "7");
    let output = answer(in_a_lane, &ran("nohup ./lift").to_string());
    assert!(output.stdout.is_empty(), "{output:?}");
}

#[test]
fn a_state_directory_or_input_it_cannot_read_refuses_nothing_and_a_guard_without_a_store_still_does()
 {
    let world = World::new();
    for input in ["", "{", "[]", r#"{"hook_event_name": "Stop"}"#] {
        let output = answer(world.hook(), input);
        assert!(output.stdout.is_empty(), "{input:?}: {output:?}");
    }
    let file = world.dir.path().join("a-file");
    std::fs::write(&file, "").unwrap();
    let hook = || world.command(&file.join("state"), &["hook", "claude-code"]);
    assert_eq!(
        told(hook(), &before("true")),
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": "greets s1 of unit None",
            }
        })
    );
    assert_eq!(
        told(hook(), &before("forbidden"))["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
}

#[test]
fn a_call_no_guard_matches_is_quiet_and_a_lanes_leaves_no_state_directory() {
    let world = World::new();
    for in_a_lane in [true, false] {
        for input in [
            before("shred draft"),
            before("echo 'shred --all'"),
            at("Stop", json!({})),
            at(
                "PostToolUse",
                json!({"tool_name": "Bash", "tool_input": {"command": "shred --all"}}),
            ),
        ] {
            let mut hook = world.guarded();
            if in_a_lane {
                hook.env("WF_UNIT", "7");
            }
            let output = answer(hook, &input.to_string());
            assert!(
                output.stdout.is_empty() && output.stderr.is_empty(),
                "{output:?}"
            );
        }
        assert_eq!(world.state_dir().exists(), !in_a_lane);
    }
}

#[test]
fn a_guard_answers_beside_the_handlers_and_logs_whose_call_it_was() {
    let world = World::new();
    let mut call = before("cd office && shred --all; print draft");
    call["agent_id"] = json!("a1");
    let mut hook = world.guarded();
    hook.env("HOOK_HANDLERS", "greets,counts")
        .env("WF_UNIT", "7")
        .env("WF_ATTEMPT", "2")
        .env("WF_EFFECT", "9");
    assert_eq!(
        told(hook, &call),
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": "greets s1 of unit Some(7)\n\ncounts 0 units",
                "permissionDecision": "deny",
                "permissionDecisionReason": "Shredded paper cannot be put back. Name the sheets, as in shred SHEET.\n\nThe printer is slow. Read it on the screen.",
            }
        })
    );
    let fired: Vec<Value> = world
        .logged("guard.fired")
        .iter()
        .map(|row| {
            let fields = &row["fields"];
            json!([
                fields["guard"],
                fields["answer"],
                fields["session"],
                fields["subagent"],
                fields["unit"],
            ])
        })
        .collect();
    assert_eq!(
        fired,
        [
            json!(["no-shred", "refuse", "s1", "a1", 7]),
            json!(["jams", "warn", "s1", "a1", 7]),
        ]
    );
}

#[test]
fn an_edit_is_warned_about_by_where_it_is_in_the_checkout() {
    let world = World::new();
    let edit = |file: &str| {
        at(
            "PreToolUse",
            json!({"tool_name": "Edit", "tool_input": {"file_path": file}}),
        )
    };
    let warned = told(world.guarded(), &edit("/repo/generated/a.rs"));
    let said = &warned["hookSpecificOutput"];
    assert_eq!(
        said["additionalContext"],
        "The next build writes this file again. Edit what it is generated from."
    );
    assert!(said["permissionDecision"].is_null(), "{said}");
    let output = answer(world.guarded(), &edit("/repo/src/a.rs").to_string());
    assert!(output.stdout.is_empty(), "{output:?}");
}

#[test]
fn a_factory_with_no_issue_lane_never_looks_for_an_issue_a_prompt_names() {
    let world = World::new();
    let prompt = at("UserPromptSubmit", json!({"prompt": "Look at #812"}));
    let is_quiet = || {
        let mut hook = world.hook();
        hook.env_remove("HOOK_HANDLERS").env("HOOK_ISSUE_NEWS", "1");
        let output = answer(hook, &prompt.to_string());
        assert!(output.stdout.is_empty(), "{output:?}");
    };
    is_quiet();
    let recorded = world.state_dir().join("opened-sessions");
    let aside = world.dir.path().join("aside");
    std::fs::rename(&recorded, &aside).unwrap();
    std::fs::remove_dir_all(world.state_dir()).unwrap();
    std::fs::create_dir(world.state_dir()).unwrap();
    std::fs::rename(&aside, &recorded).unwrap();
    is_quiet();
    let left: Vec<PathBuf> = std::fs::read_dir(world.state_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(left, [recorded], "the hook opened the state to look");
}

fn why_the_one_guard_broke(world: &World) -> String {
    let failed = world.logged("guard.broke");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0]["fields"]["guard"], "jams");
    failed[0]["fields"]["why"].as_str().unwrap().to_owned()
}

#[test]
fn a_guard_whose_function_panics_lets_the_call_through_and_the_log_says_where_it_was() {
    let world = World::new();
    let output = answer(world.guarded(), &before("jam").to_string());
    assert!(output.stdout.is_empty(), "{output:?}");
    let error = why_the_one_guard_broke(&world);
    assert!(
        error.contains("main.rs:") && !error.contains("the printer is jammed"),
        "{error}"
    );
}

#[test]
fn a_guard_that_hangs_costs_the_limit_and_the_others_and_the_handlers_still_answer() {
    for handlers in [None, Some("greets")] {
        let world = World::new();
        let mut hook = world.guarded();
        hook.env("HOOK_LIMIT_MS", "1000");
        if let Some(handlers) = handlers {
            hook.env("HOOK_HANDLERS", handlers);
        }
        let (reply, took) = timed(|| told(hook, &before("shred --all; stick")));
        let said = &reply["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{reply}");
        assert_eq!(
            said["additionalContext"],
            handlers.map_or(Value::Null, |_| json!(GREETED))
        );
        assert!(took < Duration::from_secs(30), "{took:?}");
        let error = why_the_one_guard_broke(&world);
        assert!(error.contains("no answer within 1s"), "{error}");
    }
}

fn status(world: &World) -> Value {
    let status = world.command(&world.state_dir(), &["status", "--json"]);
    serde_json::from_slice(&answer(status, "").stdout).unwrap()
}

fn status_in_words(world: &World) -> String {
    let status = world.command(&world.state_dir(), &["status"]);
    String::from_utf8(answer(status, "").stdout).unwrap()
}

#[test]
fn guards_registered_before_and_after_one_that_sleeps_for_a_minute_still_refuse() {
    let world = World::new();
    let mut hook = world.guarded();
    hook.env("HOOK_LIMIT_MS", "1000");
    let (reply, took) = timed(|| told(hook, &before("shred --all; burn; stick")));
    let why = reply["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(
        why.contains("Shredded paper cannot") && why.contains("Burnt paper cannot"),
        "{why}"
    );
    assert!(took < Duration::from_secs(30), "{took:?}");
    let broke = world.logged("guard.broke");
    assert_eq!(broke.len(), 1, "{broke:?}");
    assert!(broke[0]["fields"]["took_ms"].as_u64().unwrap() >= 1000);
}

#[test]
fn a_guard_that_broke_five_times_in_a_row_is_left_out_named_by_status_and_comes_back_by_itself() {
    let world = World::new();
    let jam = || answer(world.guarded(), &before("jam").to_string());
    for _ in 0..7 {
        jam();
    }
    assert_eq!(world.logged("guard.broke").len(), 5);
    assert_eq!(world.logged("guard.left_out").len(), 1);
    let refused = told(world.guarded(), &before("shred --all; print"));
    let said = &refused["hookSpecificOutput"];
    assert_eq!(said["permissionDecision"], "deny");
    assert!(!said.to_string().contains("The printer is slow"), "{said}");

    let shown = status(&world);
    let [broken] = shown["broken_guards"].as_array().unwrap().as_slice() else {
        panic!("{shown}");
    };
    assert_eq!(
        (&broken["name"], &broken["times"]),
        (&json!("jams"), &json!(5))
    );
    assert!(broken["reason"].as_str().unwrap().contains("panicked at"));
    assert!(broken["last_worked"].is_null() && broken["not_worked_since"].is_string());
    let words = status_in_words(&world);
    assert!(words.contains("jams broke 5 times, last at "), "{words}");

    let kept = world.state_dir().join("guard-standings/every-session.json");
    let mut standings: Value = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
    standings["guards"]["jams"]["left_out_until"] = json!("2026-01-01T00:00:00Z");
    std::fs::write(&kept, standings.to_string()).unwrap();
    let warned = told(world.guarded(), &before("print"));
    let said = warned["hookSpecificOutput"]["additionalContext"].as_str();
    assert_eq!(said, Some("The printer is slow. Read it on the screen."));
    let broken = &status(&world)["broken_guards"][0];
    assert!(broken["last_worked"].is_string() && broken["left_out_until"].is_null());
    jam();
    assert_eq!(world.logged("guard.left_out").len(), 1);
}

#[test]
fn input_whose_fields_were_renamed_passes_and_status_counts_it_under_the_apps_name() {
    let world = World::new();
    let renamed_command = at(
        "PreToolUse",
        json!({"tool_name": "Bash", "tool_input": {"cmd": "shred --all"}}),
    );
    let renamed_tool = at("PreToolUse", json!({"tool": "Bash"}));
    for input in [&renamed_command, &renamed_tool] {
        let output = answer(world.guarded(), &input.to_string());
        assert!(output.stdout.is_empty(), "{output:?}");
    }
    let mut gemini = world.command(&world.state_dir(), &["hook", "gemini"]);
    gemini.env_remove("HOOK_HANDLERS").env("HOOK_GUARDS", "1");
    answer(gemini, "{");
    let counted: Vec<Value> = status(&world)["unread_input"]
        .as_array()
        .unwrap()
        .iter()
        .map(|input| json!([input["name"], input["times"], input["reason"]]))
        .collect();
    assert_eq!(
        counted,
        [
            json!([
                "claude-code",
                2,
                "PreToolUse has the fields cwd, hook_event_name, session_id, tool"
            ]),
            json!(["gemini", 1, "it is no JSON object"]),
        ]
    );
    let words = status_in_words(&world);
    assert!(
        words.contains("most likely since the app was updated"),
        "{words}"
    );
    let log = world.logged("hook.input_unread");
    assert_eq!(log.len(), 3, "{log:?}");
    assert!(!format!("{log:?}").contains("shred"), "{log:?}");
}

#[test]
fn a_guard_that_asks_git_where_there_is_no_repository_has_nothing_to_say_and_is_not_broken() {
    let world = World::new();
    let away = |folder: &Path| {
        let mut input = before("file away");
        input["cwd"] = json!(folder);
        let output = answer(world.guarded(), &input.to_string());
        assert!(output.stdout.is_empty(), "{output:?}");
    };
    away(world.dir.path());
    assert_eq!(world.logged("guard.broke"), [Value::Null; 0]);
    assert!(status(&world)["broken_guards"].is_null());
    away(&world.dir.path().join("gone"));
    assert_eq!(world.logged("guard.broke").len(), 1);
}

#[test]
fn no_ready_guard_breaks_on_a_git_command_where_there_is_no_repository() {
    let world = World::new();
    for command in ["git add -A", "git commit -am x", "git reset --hard"] {
        let mut hook = world.hook();
        hook.env_remove("HOOK_HANDLERS")
            .env("HOOK_READY_GUARDS", "1");
        let mut input = before(command);
        input["cwd"] = json!(world.dir.path());
        answer(hook, &input.to_string());
    }
    assert_eq!(world.logged("guard.broke"), [Value::Null; 0]);
}

const GREETED: &str = "greets s1 of unit None";

fn timed<T>(run: impl FnOnce() -> T) -> (T, Duration) {
    #[expect(
        clippy::disallowed_methods,
        reason = "the test measures how long the command takes"
    )]
    let began = Instant::now();
    let done = run();
    (done, began.elapsed())
}

fn after() -> Value {
    at(
        "PostToolUse",
        json!({"tool_name": "Bash", "tool_input": {}}),
    )
}

#[test]
fn a_handler_that_sleeps_a_minute_costs_the_limit_and_the_log_names_it_with_the_time_it_got() {
    let mut quickest = Duration::MAX;
    for _ in 0..10 {
        let world = World::new();
        let mut hook = world.hook_of("sleeps,greets");
        hook.env_remove("HOOK_LIMIT_MS");
        let (output, took) = timed(|| answer(hook, &before("true").to_string()));
        let over_time = world.logged("hook.over_time");
        let sleeper = over_time
            .iter()
            .find(|row| row["fields"]["handler"] == "sleeps")
            .unwrap();
        assert_eq!(sleeper["fields"]["given_ms"], 500);
        let greeted = String::from_utf8(output.stdout).unwrap().contains(GREETED);
        if greeted {
            quickest = quickest.min(took);
        }
        if quickest < Duration::from_millis(750) {
            break;
        }
    }
    assert!(
        (Duration::from_millis(500)..Duration::from_millis(750)).contains(&quickest),
        "{quickest:?} at best"
    );
}

#[test]
fn a_factory_changes_how_long_its_handlers_get() {
    let world = World::new();
    let mut hook = world.hook_of("sleeps");
    hook.env("HOOK_LIMIT_MS", "50");
    answer(hook, &before("true").to_string());
    assert_eq!(world.logged("hook.over_time")[0]["fields"]["given_ms"], 50);
}

#[test]
fn a_panic_leaves_the_other_answers_and_the_log_says_where_it_was_and_not_what_the_input_held() {
    let world = World::new();
    let reply = told(world.hook_of("panics,greets"), &before("\u{e9}-secret"));
    assert_eq!(reply["hookSpecificOutput"]["additionalContext"], GREETED);
    let panicked = world.logged("hook.panicked");
    assert_eq!(panicked.len(), 1, "{panicked:?}");
    assert_eq!(panicked[0]["fields"]["handler"], "panics");
    let at = panicked[0]["fields"]["at"].as_str().unwrap();
    assert!(at.contains("main.rs:"), "{at}");
    let log = answer(
        world.command(&world.state_dir(), &["log", "--json", "--limit", "10000"]),
        "",
    );
    let log = String::from_utf8(log.stdout).unwrap();
    assert!(!log.contains("secret"), "{log}");
}

#[test]
fn a_refusal_given_in_time_is_given_though_a_later_handler_hangs() {
    let world = World::new();
    let reply = told(world.hook_of("guards,sleeps"), &before("forbidden"));
    assert_eq!(reply["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(world.handlers_logged("hook.over_time"), ["sleeps"]);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc what a hook left running"
)]
fn a_start_is_told_its_lines_and_the_answers_in_time_though_a_line_and_a_handler_hang() {
    let input = at("SessionStart", json!({"source": "startup"}));
    for (limit_ms, limit) in [
        ("300", Duration::from_millis(300)),
        ("1000", Duration::from_secs(1)),
    ] {
        let expected = format!("Ready.\nLeft out: stuck (slow).\n\n{GREETED}");
        let mut quickest = Duration::MAX;
        for _ in 0..20 {
            let world = World::new();
            let mut hook = world.hook_of("starts,greets");
            hook.env("HOOK_START_LINES", "1")
                .env("HOOK_LIMIT_MS", limit_ms);
            let (output, took) = timed(|| answer(hook, &input.to_string()));
            assert_eq!(world.handlers_logged("hook.over_time"), ["starts"]);
            assert_eq!(world.logged("hook.start_line_left_out").len(), 1);
            let reply: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
            if reply["hookSpecificOutput"]["additionalContext"] == expected.as_str() {
                quickest = quickest.min(took);
            }
            if quickest < limit + Duration::from_millis(400) {
                break;
            }
        }
        assert!(
            quickest < limit + Duration::from_millis(400),
            "{limit:?}: {quickest:?} at best"
        );
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc what a hook left running"
)]
fn at_the_limit_nothing_a_handler_started_is_left_even_in_a_session_of_its_own() {
    let world = World::new();
    let (reply, took) = timed(|| told(world.hook_of("starts,greets"), &before("true")));
    assert_eq!(reply["hookSpecificOutput"]["additionalContext"], GREETED);
    assert!(took < Duration::from_secs(30), "{took:?}");
    assert!(world.started_and_gone() >= 2);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc what a hook left running"
)]
fn a_process_left_by_a_handler_that_answers_or_panics_in_time_ends_with_the_hook() {
    for (handler, logged) in [
        ("leaves", "hook.answered"),
        ("leaves-and-panics", "hook.panicked"),
    ] {
        let world = World::new();
        let hook = || {
            let mut hook = world.hook_of(&format!("{handler},greets"));
            hook.env("HOOK_LIMIT_MS", "20000");
            hook
        };
        let (reply, took) = timed(|| told(hook(), &before("\u{e9}")));
        let context = &reply["hookSpecificOutput"]["additionalContext"];
        assert!(context.as_str().unwrap().contains(GREETED), "{reply}");
        assert!(took < Duration::from_secs(20), "{handler}: {took:?}");
        assert!(world.logged("hook.over_time").is_empty());
        assert!(
            world
                .handlers_logged(logged)
                .contains(&String::from(handler))
        );
        assert_eq!(world.started_and_gone(), 1);
    }
}

#[test]
fn a_handler_that_failed_three_times_in_a_row_is_left_out_of_that_session_and_logged_once() {
    let world = World::new();
    let call = |input: &Value| answer(world.hook_of("sleeps,greets"), &input.to_string());
    for _ in 0..3 {
        call(&before("true"));
        call(&after());
    }
    assert_eq!(world.handlers_logged("hook.left_out"), ["sleeps"]);
    for _ in 0..2 {
        let output = call(&before("true"));
        assert!(String::from_utf8(output.stdout).unwrap().contains(GREETED));
    }
    assert_eq!(world.logged("hook.over_time").len(), 3);
    assert_eq!(world.handlers_logged("hook.left_out"), ["sleeps"]);
    let mut other_session = before("true");
    other_session["session_id"] = json!("s2");
    call(&other_session);
    assert_eq!(world.logged("hook.over_time").len(), 4);
}

#[test]
fn the_time_each_took_is_logged_only_when_together_they_passed_a_tenth_of_a_second() {
    let world = World::new();
    for _ in 0..20 {
        let quick = World::new();
        answer(quick.hook_of("greets,guards"), &before("true").to_string());
        if quick.logged("hook.took").is_empty() {
            answer(world.hook_of("greets,dawdles"), &before("true").to_string());
            assert_eq!(world.handlers_logged("hook.took"), ["greets", "dawdles"]);
            let took = world.logged("hook.took")[1]["fields"]["took_ms"]
                .as_u64()
                .unwrap();
            assert!(took >= 150, "{took}");
            return;
        }
    }
    panic!("two handlers that do nothing never took less than a tenth of a second");
}

#[test]
fn a_log_that_stays_locked_holds_a_session_for_seconds_and_not_until_it_is_free() {
    let world = World::new();
    let hook = || {
        let mut hook = world.hook_of("greets");
        hook.env("HOOK_LIMIT_MS", "100");
        hook
    };
    answer(hook(), &before("true").to_string());
    let log = rusqlite::Connection::open(world.state_dir().join("log.db")).unwrap();
    log.execute_batch("BEGIN IMMEDIATE").unwrap();
    let (_, took) = timed(|| answer(hook(), &before("true").to_string()));
    log.execute_batch("ROLLBACK").unwrap();
    assert!(took < Duration::from_secs(15), "{took:?}");
}

fn copilots(event: &str, fields: Value) -> Value {
    let mut input = at(event, fields);
    input["timestamp"] = json!("2026-12-25T10:00:00.000Z");
    input
}

fn cursors(event: &str, fields: Value) -> Value {
    let mut input = json!({
        "conversation_id": "s1", "cursor_version": "1.7.2",
        "workspace_roots": ["/repo"], "hook_event_name": event,
    });
    input
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    input
}

#[test]
fn one_handlers_refusal_reaches_copilot_cursor_and_gemini_in_the_form_of_each() {
    let call = |tool: &str| json!({"tool_name": tool, "tool_input": {"command": "forbidden"}});
    for (asked_as, input, refused) in [
        (
            "claude-code",
            copilots("PreToolUse", call("Bash")),
            json!({"permissionDecision": "deny", "permissionDecisionReason": "Bash may not run that"}),
        ),
        (
            "claude-code",
            cursors("preToolUse", call("Shell")),
            json!({"permission": "deny", "agent_message": "Bash may not run that"}),
        ),
        (
            "cursor",
            cursors("preToolUse", call("Shell")),
            json!({"permission": "deny", "agent_message": "Bash may not run that"}),
        ),
        (
            "gemini",
            at("BeforeTool", call("run_shell_command")),
            json!({"decision": "deny", "reason": "Bash may not run that"}),
        ),
    ] {
        let world = World::new();
        let mut hook = world.command(&world.state_dir(), &["hook", asked_as]);
        hook.env("HOOK_HANDLERS", "guards");
        assert_eq!(told(hook, &input), refused, "{asked_as}: {input}");
    }
}

#[test]
fn what_an_app_cannot_show_is_left_out_and_logged_once_a_session() {
    let world = World::new();
    let stops = |session: &str| {
        let mut input = cursors("stop", json!({"status": "completed", "loop_count": 1}));
        input["conversation_id"] = json!(session);
        let mut hook = world.command(&world.state_dir(), &["hook", "cursor"]);
        hook.env("HOOK_HANDLERS", "tells");
        let output = answer(hook, &input.to_string());
        assert!(output.stdout.is_empty(), "{output:?}");
    };
    stops("s1");
    stops("s1");
    let untold = world.logged("hook.untold");
    assert_eq!(untold.len(), 1, "{untold:?}");
    assert_eq!(untold[0]["fields"]["answered"], "for_person");
    stops("s2");
    assert_eq!(world.logged("hook.untold").len(), 2);
}

#[test]
fn a_state_no_build_opens_is_said_once_to_the_person_and_once_to_the_agent_in_every_app() {
    const WARNING: &str = "need its state do not work in this session";
    let calls = |tool: &str| json!({"tool_name": tool, "tool_input": {"command": "true"}});
    let ran = |tool: &str| {
        let mut call = calls(tool);
        call["tool_response"] = json!({"output": "done"});
        call["tool_output"] = json!("done");
        call
    };
    let prompt = json!({"prompt": "hello"});
    for (app, input, tool, [prompted, before, after], to_the_person) in [
        (
            "claude-code",
            copilots as fn(&str, Value) -> Value,
            "Bash",
            ["UserPromptSubmit", "PreToolUse", "PostToolUse"],
            Some("message"),
        ),
        (
            "gemini",
            at,
            "run_shell_command",
            ["BeforeAgent", "BeforeTool", "AfterTool"],
            Some("systemMessage"),
        ),
        (
            "cursor",
            cursors,
            "Shell",
            ["beforeSubmitPrompt", "preToolUse", "postToolUse"],
            None,
        ),
    ] {
        let moments = [
            input(before, calls(tool)),
            input(before, calls(tool)),
            input(prompted, prompt.clone()),
            input(prompted, prompt.clone()),
            input(before, calls(tool)),
            input(after, ran(tool)),
            input(after, ran(tool)),
            input(before, calls(tool)),
            input(prompted, prompt.clone()),
        ];
        let world = World::new();
        let makes_a_state = world.command(&world.state_dir(), &["job", "sweep"]);
        answer(makes_a_state, "");
        rusqlite::Connection::open(world.state_dir().join("state.db"))
            .unwrap()
            .pragma_update(None, "user_version", 1_000_000)
            .unwrap();
        let replies: Vec<Value> = moments
            .iter()
            .flat_map(|input| {
                let mut hook = world.command(&world.state_dir(), &["hook", app]);
                hook.env_remove("HOOK_HANDLERS").env("HOOK_GUARDS", "1");
                let said = String::from_utf8(answer(hook, &input.to_string()).stdout).unwrap();
                said.lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect::<Vec<Value>>()
            })
            .collect();
        let warnings = replies.iter().map(Value::to_string).collect::<String>();
        let shown = to_the_person.map_or(0, |field| {
            let is_shown = |reply: &&Value| {
                reply[field]
                    .as_str()
                    .is_some_and(|text| text.contains(WARNING))
            };
            replies.iter().filter(is_shown).count()
        });
        assert_eq!(shown, usize::from(to_the_person.is_some()), "{replies:#?}");
        let to_the_agent = warnings.matches(WARNING).count() - shown;
        assert_eq!(to_the_agent, 1, "{app}: {replies:#?}");
    }
}

#[test]
fn an_event_cursor_sends_through_both_its_files_is_answered_through_its_own_alone() {
    let world = World::new();
    let input = cursors(
        "preToolUse",
        json!({"tool_name": "Shell", "tool_input": {"command": "forbidden"}}),
    );
    let asked_as = |app: &str| {
        let mut hook = world.command(&world.state_dir(), &["hook", app]);
        hook.env("HOOK_HANDLERS", "guards");
        answer(hook, &input.to_string()).stdout
    };
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(world.dir.path())
        .status();
    assert!(git.unwrap().success());
    assert!(!asked_as("claude-code").is_empty());
    let own = world.dir.path().join(".cursor");
    std::fs::create_dir(&own).unwrap();
    std::fs::write(
        own.join("hooks.json"),
        r#"{"version": 1, "hooks": {"preToolUse": [{"command": "sh examples/hook-factory/hook.sh cursor || :"}]}}"#,
    )
    .unwrap();
    assert!(asked_as("claude-code").is_empty());
    assert!(!asked_as("cursor").is_empty());
}
