#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::rc::Rc;

use serde_json::{Value, json};
use test_services::command_in_world;

const SHREDS: &str = "shred --all";
const BURNS: &str = "burn draft";
const SOFTENS_SHREDS: [(&str, &str); 2] = [
    ("HOOK_PACKS", "office=no-shred"),
    ("HOOK_SOFTENS_GUARD", "no-shred"),
];
const WATCHES_SHREDS: (&str, &str) = ("HOOK_WATCHES_GUARD", "no-shred");

struct World {
    dir: Rc<tempfile::TempDir>,
    folder: PathBuf,
    state_dir: PathBuf,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        World {
            folder: dir.path().to_owned(),
            state_dir: dir.path().join("state"),
            dir: Rc::new(dir),
        }
    }

    fn main_checkout_and_linked_worktree() -> [World; 2] {
        let World { dir, .. } = World::new();
        let root = dir.path().canonicalize().unwrap();
        let checkouts = ["main", "tree"].map(|name| World {
            dir: Rc::clone(&dir),
            folder: root.join(name),
            state_dir: root.join("main/.wf"),
        });
        let main = &checkouts[0];
        std::fs::create_dir(&main.folder).unwrap();
        main.git(&["init", "-q", "-b", "main"]);
        main.git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        main.git(&["worktree", "add", "-q", "-b", "older", "../tree"]);
        checkouts
    }

    fn git(&self, args: &[&str]) {
        let made = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgSign=false"])
            .args(args)
            .current_dir(&self.folder)
            .status()
            .unwrap();
        assert!(made.success(), "{args:?}");
    }

    fn command(&self, settings: &[(&str, &str)], args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(&self.folder)
            .env("WF_STATE_DIR", &self.state_dir)
            .env("HOOK_GUARDS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .envs(settings.iter().copied());
        command
    }

    fn hears(&self, settings: &[(&str, &str)], session: &str, moment: &Value) -> Output {
        let mut event = json!({"session_id": session, "cwd": self.folder, "tool_name": "Bash"});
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
        output
    }

    fn asks(&self, settings: &[(&str, &str)], (session, id): (&str, &str), run: &str) -> Output {
        let call = json!({
            "hook_event_name": "PreToolUse",
            "tool_use_id": id,
            "tool_input": {"command": run},
        });
        self.hears(settings, session, &call)
    }

    fn passes_in_silence(&self, settings: &[(&str, &str)], call: (&str, &str), run: &str) {
        let output = self.asks(settings, call, run);
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
    }

    fn refusal(&self, settings: &[(&str, &str)], call: (&str, &str), run: &str) -> String {
        let output = self.asks(settings, call, run);
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        said["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn ends(&self, settings: &[(&str, &str)], (session, id): (&str, &str), run: &str, how: &Value) {
        let mut moment = json!({"tool_use_id": id, "tool_input": {"command": run}});
        for (name, value) in how.as_object().unwrap() {
            moment[name] = value.clone();
        }
        let output = self.hears(settings, session, &moment);
        assert!(output.stdout.is_empty(), "{output:?}");
    }

    fn guards(&self, settings: &[(&str, &str)], args: &[&str]) -> Output {
        let args = [&["guards"], args].concat();
        self.command(settings, &args).output().unwrap()
    }

    fn prints(&self, settings: &[(&str, &str)], args: &[&str]) -> String {
        let output = self.guards(settings, args);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn watched(&self, settings: &[(&str, &str)]) -> Value {
        serde_json::from_str(&self.prints(settings, &["watched", "--json"])).unwrap()
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        let output = self
            .command(&[], &["log", "--json", "--name", name])
            .output()
            .unwrap();
        let rows: Value = serde_json::from_slice(&output.stdout).unwrap();
        let rows = rows.as_array().unwrap().iter();
        rows.map(|row| row["fields"].clone()).collect()
    }
}

fn answered() -> Value {
    json!({"hook_event_name": "PostToolUse", "tool_response": {"stdout": "done"}})
}

fn failed() -> Value {
    json!({"hook_event_name": "PostToolUseFailure", "error": "Exit code 1"})
}

#[test]
fn beside_a_watching_guard_the_strict_one_refuses_alone_and_both_are_logged() {
    let world = World::new();
    let both = format!("{SHREDS}; {BURNS}");
    let said = world.refusal(&[WATCHES_SHREDS], ("s1", "t1"), &both);
    assert!(said.contains("Burnt paper"), "{said}");
    assert!(!said.contains("hredded"), "{said}");
    let fired: Vec<Value> = world
        .logged("guard.fired")
        .iter()
        .map(|fired| {
            json!([
                fired["guard"],
                fired["answer"],
                fired["watching"],
                fired["call"]
            ])
        })
        .collect();
    assert_eq!(fired.len(), 2, "{fired:?}");
    assert!(fired.contains(&json!(["no-burn", "refuse", null, both])));
    assert!(fired.contains(&json!(["no-shred", "refuse", true, both])));
    let watched = world.watched(&[WATCHES_SHREDS]);
    let stopped = &watched["guards"][0]["would_have_stopped"];
    assert_eq!(stopped["refused_by_another"], 1, "{watched}");
}

#[test]
fn a_watching_guard_says_nothing_and_its_calls_are_told_apart_by_how_they_ended() {
    let world = World::new();
    let watches = [WATCHES_SHREDS];
    let dry = format!("{SHREDS} --dry");
    for (call, run, how) in [
        (("s1", "t1"), SHREDS, Some(answered())),
        (("s1", "t2"), SHREDS, Some(failed())),
        (("s2", "t1"), dry.as_str(), Some(failed())),
        (("s2", "t2"), SHREDS, None),
    ] {
        world.passes_in_silence(&watches, call, run);
        if let Some(how) = how {
            world.ends(&watches, call, run, &how);
        }
    }
    let watched = world.watched(&watches);
    let guards = watched["guards"].as_array().unwrap();
    assert_eq!(guards.len(), 1, "{watched}");
    assert_eq!(
        guards[0]["would_have_stopped"],
        json!({
            "calls": 4, "sessions": 2, "succeeded": 1, "failed": 2,
            "refused_by_another": 0, "end_not_recorded": 1,
        })
    );
    let examples = guards[0]["examples"].as_array().unwrap();
    assert_eq!(examples.len(), 4, "{watched}");
    assert_eq!(
        json!([examples[1]["call"], examples[1]["end"]]),
        json!([dry, "failed"])
    );
    let told = world.prints(&watches, &["watched"]);
    let counted = "4 calls in 2 sessions: 1 succeeded, 2 failed, 1 with no end recorded";
    assert!(told.contains(counted), "{told}");
    let listed = world.prints(&watches, &["list"]);
    assert!(listed.contains("the factory has it only watch"), "{listed}");
    assert!(!listed.contains("4 times"), "{listed}");
}

#[test]
fn at_most_five_calls_are_shown() {
    let world = World::new();
    for at in 0..6 {
        let id = format!("t{at}");
        world.passes_in_silence(&[WATCHES_SHREDS], ("s1", &id), SHREDS);
    }
    let watched = world.watched(&[WATCHES_SHREDS]);
    let guard = &watched["guards"][0];
    assert_eq!(guard["would_have_stopped"]["calls"], 6);
    assert_eq!(guard["examples"].as_array().unwrap().len(), 5);
}

#[test]
fn a_call_a_watching_guard_broke_on_is_told_as_that_and_counted_nowhere_else() {
    let world = World::new();
    let watches = [("HOOK_WATCHES_GUARD", "jams")];
    world.passes_in_silence(&watches, ("s1", "t1"), "print draft");
    let broken = world.asks(&watches, ("s1", "t2"), "jam");
    assert!(broken.stdout.is_empty(), "{broken:?}");
    let watched = world.watched(&watches);
    let guard = &watched["guards"][0];
    assert_eq!(guard["broke_on"], 1, "{watched}");
    assert_eq!(guard["would_have_stopped"]["calls"], 0, "{watched}");
    assert_eq!(guard["would_have_warned_about"]["calls"], 1, "{watched}");
    let told = world.prints(&watches, &["watched"]);
    assert!(told.contains("broke on 1 call, so"), "{told}");
}

#[test]
fn a_machine_makes_a_guard_strict_or_watch_and_the_log_says_who_and_why() {
    let world = World::new();
    world.passes_in_silence(&[WATCHES_SHREDS], ("s1", "t1"), SHREDS);
    let seen = ["strict", "no-shred", "--why", "never wrong"];
    world.prints(&[WATCHES_SHREDS], &seen);
    world.refusal(&[WATCHES_SHREDS], ("s1", "t2"), SHREDS);
    world.prints(&[WATCHES_SHREDS], &["watch", "no-shred", "--why", "wrong"]);
    world.passes_in_silence(&[WATCHES_SHREDS], ("s1", "t3"), SHREDS);
    let ways: Vec<Value> = world
        .logged("guard.way")
        .iter()
        .map(|way| json!([way["guard"], way["to"], way["by"], way["why"]]))
        .collect();
    assert_eq!(
        ways,
        [
            json!(["no-shred", "strict_here", "owner", "never wrong"]),
            json!(["no-shred", "watching_here", "owner", "wrong"]),
        ]
    );
}

#[test]
fn a_name_the_factory_does_not_have_is_an_error_that_lists_the_names() {
    let world = World::new();
    for way in ["strict", "watch"] {
        let output = world.guards(&[], &[way, "no-shed"]);
        assert!(!output.status.success(), "{output:?}");
        let said = String::from_utf8(output.stderr).unwrap();
        let names =
            "no guard named no-shed: name one of asks-git, generated, jams, no-burn, no-shred";
        assert!(said.contains(names), "{said}");
    }
}

#[test]
fn a_change_of_the_code_ends_the_machines_setting_and_the_next_look_says_so_once() {
    let world = World::new();
    world.prints(&[], &["watch", "no-shred", "--why", "in the way"]);
    world.passes_in_silence(&[], ("s1", "t1"), SHREDS);
    world.refusal(&SOFTENS_SHREDS, ("s1", "t2"), SHREDS);
    let told = world.prints(&SOFTENS_SHREDS, &["watched"]);
    for says in [
        "no longer set to watching",
        "softened",
        "by the operator: in the way",
    ] {
        assert!(told.contains(says), "no {says} in {told}");
    }
    let told = world.prints(&SOFTENS_SHREDS, &["watched"]);
    assert!(!told.contains("no longer set"), "{told}");
    world.refusal(&[], ("s1", "t3"), SHREDS);
}

#[test]
fn a_linked_worktree_with_other_code_neither_ends_nor_replaces_nor_announces_a_setting() {
    let [main, tree] = World::main_checkout_and_linked_worktree();
    let watches = [WATCHES_SHREDS];
    main.prints(&watches, &["strict", "no-shred", "--why", "never wrong"]);
    tree.prints(&[], &["list"]);
    let watched = tree.watched(&[]);
    assert_eq!(watched["ended_by_the_code"], json!([]), "{watched}");
    tree.refusal(&[], ("s1", "t1"), SHREDS);
    for way in ["strict", "watch"] {
        let refused = tree.guards(&[], &[way, "no-shred"]);
        assert!(!refused.status.success(), "{refused:?}");
        let said = String::from_utf8(refused.stderr).unwrap();
        let where_to = format!("run it in the main checkout {}", main.folder.display());
        assert!(said.contains(&where_to), "{said}");
    }
    main.refusal(&watches, ("s2", "t1"), SHREDS);

    main.prints(&[], &["list"]);
    main.passes_in_silence(&watches, ("s2", "t2"), SHREDS);
    for looks_from in [&tree, &tree, &main] {
        let told = looks_from.prints(&watches, &["watched"]);
        assert!(told.contains("then changed it to strict"), "{told}");
    }
    let told = main.prints(&watches, &["watched"]);
    assert!(!told.contains("no longer set"), "{told}");
}

#[test]
fn a_hook_under_the_main_checkouts_changed_code_ends_the_setting_for_good() {
    let judges_a_call = |world: &World| {
        world.asks(&SOFTENS_SHREDS, ("s1", "t1"), "ls");
    };
    let starts_a_session = |world: &World| {
        let starts = json!({"hook_event_name": "SessionStart", "source": "startup"});
        world.hears(&SOFTENS_SHREDS, "s1", &starts);
    };
    let hooks: [&dyn Fn(&World); 2] = [&judges_a_call, &starts_a_session];
    for hook in hooks {
        let [main, tree] = World::main_checkout_and_linked_worktree();
        main.prints(&[], &["watch", "no-shred", "--why", "in the way"]);
        hook(&tree);
        main.passes_in_silence(&[], ("s2", "t1"), SHREDS);
        hook(&main);
        main.refusal(&[], ("s2", "t2"), SHREDS);
        let told = main.prints(&[], &["watched"]);
        assert!(told.contains("then changed it to softened"), "{told}");
        let told = main.prints(&[], &["watched"]);
        assert!(!told.contains("no longer set"), "{told}");
    }
}

#[test]
fn a_session_cannot_have_a_guard_only_watch() {
    let world = World::new();
    let said = world.refusal(&[], ("s1", "t1"), "hook-factory guards watch no-shred");
    assert!(said.contains("Only a person"), "{said}");
}
