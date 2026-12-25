#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const SHREDS: &str = "shred --all";
const PRINTS: &str = "print draft";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let world = World { dir };
        let made = Command::new("git")
            .args(["init", "-q"])
            .current_dir(world.dir.path())
            .status()
            .unwrap();
        assert!(made.success());
        world
    }

    fn command(&self, settings: &[(&str, &str)], args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .envs(settings.iter().copied());
        command
    }

    fn hears(&self, settings: &[(&str, &str)], moment: &Value) -> Value {
        let mut event = json!({"session_id": "s1", "cwd": self.dir.path()});
        for (name, value) in moment.as_object().unwrap() {
            event[name] = value.clone();
        }
        let mut hook = self
            .command(settings, &["hook", "claude-code"])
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
        if output.stdout.is_empty() {
            return Value::Null;
        }
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        said["hookSpecificOutput"].clone()
    }

    fn runs(&self, settings: &[(&str, &str)], command: &str) -> Value {
        let call = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        self.hears(settings, &call)
    }

    fn lists(&self, settings: &[(&str, &str)]) -> String {
        let output = self.command(settings, &["guards", "list"]).output();
        printed(&output.unwrap())
    }

    fn listed(&self, settings: &[(&str, &str)], name: &str) -> Value {
        let output = self
            .command(settings, &["guards", "list", "--json"])
            .output();
        let shown: Value = serde_json::from_str(&printed(&output.unwrap())).unwrap();
        let guards = shown["guards"].as_array().unwrap();
        let mut named = guards.iter().filter(|guard| guard["guard"] == name);
        let guard = named.next().unwrap_or_else(|| panic!("{shown}")).clone();
        assert!(named.next().is_none(), "{shown}");
        guard
    }
}

fn printed(output: &Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
fn a_factory_that_drops_one_guard_of_its_pack_has_the_others_and_the_list_says_so() {
    let world = World::new();
    let drops = [
        ("HOOK_PACKS", "office=no-shred+generated+jams"),
        ("HOOK_DROPS_GUARD", "jams"),
    ];
    assert_eq!(world.runs(&drops, SHREDS)["permissionDecision"], "deny");
    assert_eq!(world.runs(&drops, PRINTS), Value::Null);
    let dropped = world.listed(&drops, "jams");
    assert_eq!(
        (&dropped["dropped"], &dropped["apps"]),
        (&json!(true), &json!([]))
    );
    let kept = world.listed(&drops, "no-shred");
    assert_eq!(
        kept,
        json!({
            "guard": "no-shred",
            "stops": "Shredded paper cannot be put back.",
            "answer": "refuse",
            "dropped": false,
            "softened": false,
            "watching": false,
            "set_on_this_machine": false,
            "packs": ["office"],
            "by_wf": false,
            "new_until": null,
            "fired_in_30_days": 1,
            "apps": [],
        })
    );
    let told = world.lists(&drops);
    assert!(told.contains("jams (dropped)"), "{told}");
    assert!(told.contains("mcp --install"), "{told}");
}

#[test]
fn a_guard_of_two_packs_answers_once_and_a_softened_one_warns() {
    let world = World::new();
    let shares = ("HOOK_PACKS", "office=no-shred,archive=no-shred+generated");
    let said = world.runs(&[shares], SHREDS);
    let reason = said["permissionDecisionReason"].as_str().unwrap();
    assert_eq!(reason.matches("cannot be put back").count(), 1, "{reason}");
    let listed = world.listed(&[shares], "no-shred");
    assert_eq!(listed["packs"], json!(["office", "archive"]));
    let softens = [shares, ("HOOK_SOFTENS_GUARD", "no-shred")];
    let said = world.runs(&softens, SHREDS);
    assert_ne!(said["permissionDecision"], "deny", "{said}");
    let told = said["additionalContext"].as_str().unwrap();
    assert!(told.contains("cannot be put back"), "{said}");
    let listed = world.listed(&softens, "no-shred");
    assert_eq!(
        (
            &listed["answer"],
            &listed["softened"],
            &listed["fired_in_30_days"]
        ),
        (&json!("warn"), &json!(true), &json!(2))
    );
}

#[test]
fn a_ready_made_guard_that_is_softened_says_that_the_call_goes_through() {
    let world = World::new();
    let pack = ("HOOK_PACKS", "ready=killing");
    let kills = "ssh elsewhere 'pkill -f paper-feeder'";
    let refused = world.runs(&[pack], kills);
    assert_eq!(refused["permissionDecision"], "deny", "{refused}");
    let reason = refused["permissionDecisionReason"].as_str().unwrap();
    assert!(!reason.contains("goes through"), "{reason}");
    let softened = world.runs(&[pack, ("HOOK_SOFTENS_GUARD", "killing")], kills);
    assert_ne!(softened["permissionDecision"], "deny", "{softened}");
    let told = softened["additionalContext"].as_str().unwrap();
    assert!(told.starts_with("The call goes through: "), "{told}");
    assert!(told.contains("would also kill the shell"), "{told}");
    assert!(!told.contains("Not run"), "{told}");
}

#[test]
fn softening_a_guard_of_a_pack_leaves_the_factorys_own_of_that_name_refusing_as_the_list_says() {
    let world = World::new();
    let clashes = [
        ("HOOK_GUARDS", "1"),
        ("HOOK_PACKS", "office=no-shred"),
        ("HOOK_SOFTENS_GUARD", "no-shred"),
    ];
    let listed = world.lists(&clashes);
    assert!(
        listed.contains("answer   refuse\n  from     the factory's own"),
        "{listed}"
    );
    assert_eq!(world.runs(&clashes, SHREDS)["permissionDecision"], "deny");
}

#[test]
fn dropping_a_name_no_pack_has_stops_the_program_at_start_with_the_known_names() {
    let world = World::new();
    for call in [
        "HOOK_DROPS_GUARD",
        "HOOK_SOFTENS_GUARD",
        "HOOK_WATCHES_GUARD",
    ] {
        let mistyped = [("HOOK_PACKS", "office=no-shred+jams"), (call, "no-shed")];
        let output = world.command(&mistyped, &["status"]).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(said.contains("\"no-shed\""), "{said}");
        assert!(said.contains("name one of jams, no-shred"), "{said}");
    }
}

#[test]
fn a_guard_a_pack_gains_after_a_sessions_start_is_marked_as_new() {
    let world = World::new();
    let before = [("HOOK_PACKS", "office=no-shred")];
    let start = json!({"hook_event_name": "SessionStart", "source": "startup"});
    world.hears(&before, &start);
    let after = [("HOOK_PACKS", "office=no-shred+jams")];
    let told = world.lists(&after);
    assert!(told.contains("jams (new until "), "{told}");
    assert!(told.contains("no-shred\n"), "{told}");
}

#[test]
fn a_guard_holds_in_the_apps_whose_hooks_this_checkout_has() {
    let world = World::new();
    let pack = [("HOOK_PACKS", "office=no-shred")];
    let manifest = world.dir.path().join("examples/hook-factory");
    std::fs::create_dir_all(&manifest).unwrap();
    std::fs::write(manifest.join("Cargo.toml"), "").unwrap();
    let apps = ["--app", "codex", "--app", "cursor", "--app", "gemini"];
    let install = [&["mcp", "--install"][..], &apps].concat();
    printed(&world.command(&pack, &install).output().unwrap());
    assert_eq!(
        world.listed(&pack, "no-shred")["apps"],
        json!(["claude-code", "codex", "copilot", "cursor", "gemini"])
    );
    let told = world.lists(&pack);
    assert!(!told.contains("No guard holds"), "{told}");
    for hooks in [
        ".codex/hooks.json",
        ".cursor/hooks.json",
        ".gemini/settings.json",
    ] {
        std::fs::remove_file(world.dir.path().join(hooks)).unwrap();
    }
    assert_eq!(
        world.listed(&pack, "no-shred")["apps"],
        json!(["claude-code", "copilot"])
    );
    let told = world.lists(&pack);
    assert!(
        told.contains("No guard holds in codex or cursor or gemini:"),
        "{told}"
    );
}
