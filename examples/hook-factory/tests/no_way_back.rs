#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const PUBLISHES: &str = "cargo publish -p greeting";
const DEPLOYS: &str = "./deploy.sh prod";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_DEPLOYS", "1")
            .env("HOOK_GUARDS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        command
    }

    fn hears(&self, mut hook: Command, moment: &Value) -> Value {
        let mut event = json!({"session_id": "s1", "cwd": self.dir.path()});
        for (name, value) in moment.as_object().unwrap() {
            event[name] = value.clone();
        }
        let mut hook = hook
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = hook.stdin.take().unwrap();
        stdin.write_all(event.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = hook.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let said = String::from_utf8(output.stdout).unwrap();
        if said.is_empty() {
            return Value::Null;
        }
        serde_json::from_str(&said).unwrap()
    }

    fn claude_code_hears(&self, moment: &Value) -> Value {
        self.hears(self.command(&["hook", "claude-code"]), moment)
    }

    fn asks_about(&self, id: &str, run: &str) {
        let said = self.claude_code_hears(&call(id, run, "default"));
        assert_eq!(decision(&said), "ask", "{run}: {said}");
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        let output = self
            .command(&["log", "--json", "--name", name])
            .output()
            .unwrap();
        let rows: Value = serde_json::from_slice(&output.stdout).unwrap();
        let rows = rows.as_array().unwrap().iter();
        rows.map(|row| row["fields"].clone()).collect()
    }
}

fn call(id: &str, run: &str, mode: &str) -> Value {
    json!({
        "hook_event_name": "PreToolUse",
        "permission_mode": mode,
        "tool_use_id": id,
        "tool_name": "Bash",
        "tool_input": {"command": run},
    })
}

fn decision(said: &Value) -> &Value {
    &said["hookSpecificOutput"]["permissionDecision"]
}

fn code_in(said: &Value) -> Option<String> {
    let why = said["hookSpecificOutput"]["permissionDecisionReason"].as_str()?;
    let (_, code) = why.rsplit_once("hook-factory guards allow ")?;
    Some(code.to_owned())
}

#[test]
fn one_call_is_asked_about_in_the_default_mode_and_refused_with_a_code_where_no_prompt_is_known() {
    let world = World::new();
    let said = world.claude_code_hears(&call("t1", PUBLISHES, "default"));
    assert_eq!(decision(&said), "ask", "{said}");
    assert_eq!(code_in(&said), None, "{said}");
    for (app, mode) in [
        ("codex", "default"),
        ("codex", "bypassPermissions"),
        ("claude-code", "bypassPermissions"),
        ("claude-code", "dontAsk"),
        ("claude-code", "a-mode-to-come"),
    ] {
        let hook = world.command(&["hook", app]);
        let said = world.hears(hook, &call("t1", PUBLISHES, mode));
        assert_eq!(decision(&said), "deny", "{app} {mode}: {said}");
        assert!(code_in(&said).is_some(), "{app} {mode}: {said}");
        assert!(
            !said.to_string().contains("\"ask\""),
            "{app} {mode}: {said}"
        );
    }
}

#[test]
fn a_person_lets_the_call_through_once_where_the_app_cannot_ask() {
    let world = World::new();
    let runs = || {
        let hook = world.command(&["hook", "codex"]);
        world.hears(hook, &call("t1", PUBLISHES, "default"))
    };
    let code = code_in(&runs()).unwrap();
    let allowed = world.command(&["guards", "allow", &code]).output().unwrap();
    assert!(allowed.status.success(), "{allowed:?}");
    assert_eq!(decision(&runs()), &Value::Null);
    assert_eq!(decision(&runs()), "deny");
}

#[test]
fn a_lanes_session_is_refused_in_every_mode_and_shown_no_code() {
    let world = World::new();
    let mut hook = world.command(&["hook", "claude-code"]);
    hook.env("WF_UNIT", "7")
        .env("WF_ATTEMPT", "1")
        .env("WF_EFFECT", "3");
    let said = world.hears(hook, &call("t1", PUBLISHES, "default"));
    assert_eq!(decision(&said), "deny", "{said}");
    assert_eq!(code_in(&said), None, "{said}");
}

#[test]
fn a_factorys_deploy_to_production_asks_and_one_to_staging_passes() {
    let world = World::new();
    world.asks_about("t1", DEPLOYS);
    let staging = world.claude_code_hears(&call("t2", "./deploy.sh staging", "default"));
    assert_eq!(staging, Value::Null);
}

#[test]
fn the_log_says_that_a_person_was_asked_and_whether_the_call_then_ran() {
    let world = World::new();
    let ends = |id: &str, run: &str, how: Value| {
        let mut moment = how;
        moment["tool_use_id"] = json!(id);
        moment["tool_name"] = json!("Bash");
        moment["tool_input"] = json!({"command": run});
        world.claude_code_hears(&moment);
    };
    let answered = json!({"hook_event_name": "PostToolUse", "tool_response": {"stdout": "done"}});
    let failed = json!({"hook_event_name": "PostToolUseFailure", "error": "Exit code 1"});
    world.asks_about("t1", PUBLISHES);
    ends("t0", "ls", answered.clone());
    ends("t1", PUBLISHES, answered);
    world.asks_about("t2", PUBLISHES);
    ends("t2", PUBLISHES, failed);
    world.asks_about("t3", DEPLOYS);
    let mut of_a_subagent = call("t4", DEPLOYS, "default");
    of_a_subagent["agent_id"] = json!("a1");
    assert_eq!(decision(&world.claude_code_hears(&of_a_subagent)), "ask");
    let says_something_else = json!({"hook_event_name": "UserPromptSubmit", "prompt": "Wait."});
    world.claude_code_hears(&says_something_else);
    assert_eq!(world.logged("guard.asked_call").len(), 3);
    world.claude_code_hears(&json!({"hook_event_name": "SessionEnd", "reason": "clear"}));

    let fired = world.logged("guard.fired");
    assert_eq!(fired.len(), 4, "{fired:?}");
    let settled = world.logged("guard.asked_call");
    let how_it_went = |run: &str| {
        let mut went: Vec<(String, Value, Value)> = fired
            .iter()
            .filter(|fired| fired["call"] == run && fired["answer"] == "ask")
            .map(|fired| {
                let mut of_it = settled.iter().filter(|one| one["asked"] == fired["asked"]);
                let one = of_it.next().unwrap();
                assert!(of_it.next().is_none(), "{settled:?}");
                (
                    one["to"].as_str().unwrap().to_owned(),
                    one["ended"].clone(),
                    fired["subagent"].clone(),
                )
            })
            .collect();
        went.sort_by_key(|(to, ended, by)| format!("{to}{ended}{by}"));
        went
    };
    let ran = |ended: &str| (String::from("ran"), json!(ended), Value::Null);
    assert_eq!(how_it_went(PUBLISHES), [ran("failed"), ran("succeeded")]);
    let did_not = |by: Value| (String::from("did_not_run"), Value::Null, by);
    assert_eq!(
        how_it_went(DEPLOYS),
        [did_not(json!("a1")), did_not(Value::Null)]
    );
}

#[test]
fn a_call_another_guard_refuses_is_logged_as_one_nobody_was_asked_about() {
    let world = World::new();
    let both = format!("shred --all && {PUBLISHES}");
    let said = world.claude_code_hears(&call("t1", &both, "default"));
    assert_eq!(decision(&said), "deny", "{said}");
    let fired = world.logged("guard.fired");
    let asks = fired
        .iter()
        .find(|fired| fired["guard"] == "no-way-back")
        .unwrap();
    assert_eq!(asks["asked"], Value::Null, "{asks}");
    assert_eq!(asks["refused_by_another"], true, "{asks}");
}

#[test]
fn a_handlers_question_counts_as_a_refusal_beside_a_watching_guard_where_the_app_cannot_ask() {
    for (app, mode, says) in [
        ("codex", "default", "deny"),
        ("claude-code", "bypassPermissions", "deny"),
        ("claude-code", "default", "ask"),
    ] {
        let world = World::new();
        let hears = |moment: &Value| {
            let mut hook = world.command(&["hook", app]);
            hook.env("HOOK_HANDLERS", "asks")
                .env("HOOK_WATCHES_GUARD", "no-burn");
            world.hears(hook, moment)
        };
        let mut burns = call("t1", "burn draft", mode);
        assert_eq!(decision(&hears(&burns)), says, "{app} {mode}");
        burns["hook_event_name"] = json!("PostToolUse");
        burns["tool_response"] = json!({"stdout": "done"});
        hears(&burns);
        let is_refused = says == "deny";
        let fired = world.logged("guard.fired");
        assert_eq!(fired.len(), 1, "{app} {mode}: {fired:?}");
        assert_eq!(fired[0]["watching"], true, "{app} {mode}: {fired:?}");
        assert_eq!(
            fired[0]["refused_by_another"], is_refused,
            "{app} {mode}: {fired:?}"
        );
        let waited_for = world.logged("guard.watched_call_ended");
        assert_eq!(waited_for.is_empty(), is_refused, "{app} {mode}");
    }
}
