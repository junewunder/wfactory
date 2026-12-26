#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const COMMIT: &str = "git commit -m 'Fix the login'";
const GUARD: &str = "guards=switched-checkout";

struct World {
    dir: tempfile::TempDir,
    calls: Cell<usize>,
}

struct Sent<'a> {
    call: String,
    command: &'a str,
    in_the_background: bool,
}

struct Session<'a> {
    world: &'a World,
    id: &'a str,
    subagent: Option<&'a str>,
    folder: PathBuf,
    guards: &'a str,
    handlers: &'a str,
}

fn git(folder: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=a@example.com"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main", "checkout"]);
        let world = World {
            dir,
            calls: Cell::new(0),
        };
        let checkout = world.checkout();
        git(&checkout, &["commit", "-q", "--allow-empty", "-m", "Start"]);
        git(&checkout, &["switch", "-q", "-c", "topic"]);
        git(
            &checkout,
            &["commit", "-q", "--allow-empty", "-m", "Theirs"],
        );
        git(&checkout, &["switch", "-q", "main"]);
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn checkout(&self) -> PathBuf {
        self.at("checkout")
    }

    fn session<'a>(&'a self, id: &'a str) -> Session<'a> {
        Session {
            world: self,
            id,
            subagent: None,
            folder: self.checkout(),
            guards: GUARD,
            handlers: "",
        }
    }

    fn command(&self, args: &[&str], packs: &str) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.checkout())
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_PACKS", packs)
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        command
    }

    fn log(&self) -> String {
        let log = self
            .command(&["log", "--json", "--limit", "10000"], GUARD)
            .output()
            .unwrap();
        String::from_utf8(log.stdout).unwrap()
    }

    fn holds_without_a_fault(&self) {
        let log = self.log();
        for fault in ["guard.broke", "guard.not_followed"] {
            assert!(!log.contains(fault), "{log}");
        }
    }
}

impl Session<'_> {
    fn hears(&self, event: &str, sent: &Sent<'_>, run: &mut Command) -> Option<Value> {
        let Sent {
            call,
            command,
            in_the_background,
        } = sent;
        let input = json!({
            "session_id": self.id,
            "agent_id": self.subagent,
            "cwd": self.folder,
            "hook_event_name": event,
            "tool_name": "Bash",
            "tool_use_id": call,
            "tool_input": {"command": command, "run_in_background": in_the_background},
            "tool_response": {"stdout": ""},
        });
        let mut hook = run
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = hook.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = hook.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        (!output.stdout.is_empty()).then(|| serde_json::from_slice(&output.stdout).unwrap())
    }

    fn hook(&self) -> Command {
        let mut hook = self.world.command(&["hook", "claude-code"], self.guards);
        hook.env("HOOK_HANDLERS", self.handlers);
        hook
    }

    fn sends<'c>(&self, command: &'c str) -> Sent<'c> {
        let nth = self.world.calls.get();
        self.world.calls.set(nth + 1);
        Sent {
            call: format!("call-{nth}"),
            command,
            in_the_background: false,
        }
    }

    fn before(&self, command: &str) -> Option<String> {
        self.is_refused(&self.sends(command))
    }

    fn is_refused(&self, sent: &Sent<'_>) -> Option<String> {
        let said = self.hears("PreToolUse", sent, &mut self.hook())?;
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        Some(said["permissionDecisionReason"].as_str()?.to_owned())
    }

    fn runs(&self, command: &str, does: impl FnOnce()) {
        self.goes_through(&self.sends(command), does);
    }

    fn switches_to(&self, branch: &str) {
        self.runs(&format!("git switch {branch}"), || {
            git(&self.folder, &["switch", "-q", branch]);
        });
    }

    fn starts_in_the_background(&self, command: &str) {
        let sent = Sent {
            in_the_background: true,
            ..self.sends(command)
        };
        self.goes_through(&sent, || {});
    }

    fn goes_through(&self, sent: &Sent<'_>, does: impl FnOnce()) {
        assert_eq!(self.is_refused(sent), None, "{}", sent.command);
        does();
        let said = self.hears("PostToolUse", sent, &mut self.hook());
        assert_eq!(said, None, "{}", sent.command);
    }
}

#[test]
fn a_commit_after_a_switch_made_elsewhere_is_refused_once_with_both_branches_and_the_way_back() {
    let world = World::new();
    let session = world.session("one");
    session.runs("ls", || {});
    git(&world.checkout(), &["switch", "-q", "topic"]);
    session.runs("cargo test", || {});
    let said = session.before(COMMIT).unwrap();
    for told in [
        "from the branch main to the branch topic",
        "on main is \"Start\" (",
        "on topic is \"Theirs\" (",
        "`git switch main`",
        "Sent again, the same call passes.",
    ] {
        assert!(said.contains(told), "{told}: {said}");
    }
    assert!(!said.contains("guards allow"), "{said}");
    session.runs(COMMIT, || {});
    session.runs("git push", || {});
    let log = world.log();
    assert!(log.contains("known_branch.moved"), "{log}");
    world.holds_without_a_fault();
}

#[test]
fn every_way_to_act_on_the_branch_is_refused_and_a_first_call_never_is() {
    let world = World::new();
    let checkout = world.checkout();
    for (nth, acts) in [
        "git merge topic",
        "git rebase main",
        "git reset --hard HEAD~1",
        "git push",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("s{nth}");
        let session = world.session(&id);
        session.runs("ls", || {});
        git(&checkout, &["switch", "-q", "topic"]);
        assert_eq!(world.session(&format!("new{nth}")).before(acts), None);
        assert!(session.before(acts).is_some(), "{acts}");
        git(&checkout, &["switch", "-q", "main"]);
    }
    world.holds_without_a_fault();
}

#[test]
fn a_switch_the_session_made_itself_is_no_surprise() {
    let world = World::new();
    let checkout = world.checkout();
    let session = world.session("one");
    for (command, to) in [
        ("git switch topic", "topic"),
        ("cargo build && git checkout main && cargo test", "main"),
        ("./release.sh", "topic"),
    ] {
        session.runs(command, || git(&checkout, &["switch", "-q", to]));
        session.runs(COMMIT, || {});
    }
    git(&checkout, &["switch", "-q", "main"]);
    session.runs("git switch topic && git commit -m x", || {
        git(&checkout, &["switch", "-q", "topic"]);
    });
    session.runs(COMMIT, || {});
    world.holds_without_a_fault();
}

#[test]
fn commits_from_elsewhere_on_the_same_branch_are_no_switch() {
    let world = World::new();
    let session = world.session("one");
    session.runs("ls", || {});
    let more = ["commit", "-q", "--allow-empty", "-m", "More"];
    git(&world.checkout(), &more);
    session.runs(COMMIT, || {});
    world.holds_without_a_fault();
}

#[test]
fn a_subagent_that_switches_in_a_work_tree_of_its_own_never_stops_its_parent() {
    let world = World::new();
    let theirs = world.at("theirs");
    let add = ["worktree", "add", "-q", "-b", "helper", "../theirs"];
    git(&world.checkout(), &add);
    let parent = world.session("one");
    let subagent = Session {
        subagent: Some("helper"),
        folder: theirs.clone(),
        ..world.session("one")
    };
    parent.runs("ls", || {});
    subagent.runs("git switch topic", || {
        git(&theirs, &["switch", "-q", "topic"]);
    });
    subagent.runs(COMMIT, || {});
    parent.runs(COMMIT, || {});
    git(&theirs, &["switch", "-q", "helper"]);
    parent.runs("git push", || {});
    let said = subagent.before(COMMIT).unwrap();
    assert!(said.contains("topic to the branch helper"), "{said}");
    world.holds_without_a_fault();
}

#[test]
fn a_move_to_a_detached_head_counts_as_a_switch() {
    let world = World::new();
    let checkout = world.checkout();
    let session = world.session("one");
    session.runs("ls", || {});
    git(&checkout, &["switch", "-q", "--detach"]);
    let said = session.before(COMMIT).unwrap();
    assert!(said.contains("to a detached head at "), "{said}");
    git(&checkout, &["switch", "-q", "main"]);
    let said = session.before(COMMIT).unwrap();
    assert!(said.contains("`git switch --detach "), "{said}");
    world.holds_without_a_fault();
}

#[test]
fn a_branch_that_is_gone_is_made_again_at_the_commit_the_session_left_it_on() {
    let world = World::new();
    let checkout = world.checkout();
    git(&checkout, &["switch", "-q", "topic"]);
    let session = world.session("one");
    session.runs("ls", || {});
    git(&checkout, &["switch", "-q", "main"]);
    git(&checkout, &["branch", "-q", "-D", "topic"]);
    let said = session.before(COMMIT).unwrap();
    let back = said.split('`').nth(1).unwrap();
    assert!(back.starts_with("git switch -c topic "), "{said}");
    let args: Vec<&str> = back.split(' ').skip(1).collect();
    git(&checkout, &args);
    world.holds_without_a_fault();
}

#[test]
fn a_switch_another_session_made_during_a_long_call_is_told_too() {
    let world = World::new();
    let checkout = world.checkout();
    for (nth, long) in ["cargo test", "git add . && cargo test"]
        .into_iter()
        .enumerate()
    {
        let ids = [format!("mine{nth}"), format!("other{nth}")];
        let [mine, other] = ids.each_ref().map(|id| world.session(id));
        mine.runs(long, || other.switches_to("topic"));
        other.runs(COMMIT, || {});
        let said = mine.before(COMMIT).unwrap();
        assert!(said.contains("main to the branch topic"), "{long}: {said}");
        git(&checkout, &["switch", "-q", "main"]);
    }
    world.holds_without_a_fault();
}

#[test]
fn a_switch_another_session_made_beside_a_running_subagent_is_told_too() {
    let world = World::new();
    let theirs = world.at("theirs");
    let add = ["worktree", "add", "-q", "-b", "helper", "../theirs"];
    git(&world.checkout(), &add);
    let (parent, other) = (world.session("mine"), world.session("other"));
    let subagent = Session {
        subagent: Some("helper"),
        folder: theirs,
        ..world.session("mine")
    };
    parent.runs("ls", || {});
    subagent.runs("cargo test", || {
        other.switches_to("topic");
        parent.runs("ls", || {});
        let said = parent.before(COMMIT).unwrap();
        assert!(said.contains("main to the branch topic"), "{said}");
        parent.runs(COMMIT, || {});
    });
    world.holds_without_a_fault();
}

#[test]
fn a_call_refused_by_any_guard_is_not_taken_to_run_on() {
    let world = World::new();
    let checkout = world.checkout();
    for (id, switched_first, refused) in [
        ("by this guard", "topic", COMMIT),
        ("by another", "main", "shred --all"),
        ("by a handler that cannot ask", "main", "burn draft"),
    ] {
        let parent = Session {
            guards: "guards=switched-checkout+no-shred",
            handlers: "asks",
            ..world.session(id)
        };
        let subagent = Session {
            subagent: Some("helper"),
            guards: parent.guards,
            handlers: parent.handlers,
            ..world.session(id)
        };
        parent.runs("ls", || {});
        git(&checkout, &["switch", "-q", switched_first]);
        assert!(subagent.before(refused).is_some(), "{id}");
        git(&checkout, &["switch", "-q", "--detach"]);
        let said = parent.before(COMMIT).unwrap();
        assert!(said.contains("to a detached head at "), "{id}: {said}");
        git(&checkout, &["switch", "-q", "main"]);
    }
    world.holds_without_a_fault();
}

#[test]
fn a_background_script_may_switch_but_hides_no_switch_of_another_session() {
    let world = World::new();
    let checkout = world.checkout();
    let session = world.session("script");
    session.starts_in_the_background("./release.sh");
    git(&checkout, &["switch", "-q", "topic"]);
    session.runs(COMMIT, || {});
    git(&checkout, &["switch", "-q", "main"]);
    let session = world.session("server");
    session.starts_in_the_background("./serve.sh");
    world.session("other").switches_to("topic");
    let said = session.before(COMMIT).unwrap();
    assert!(said.contains("main to the branch topic"), "{said}");
    world.holds_without_a_fault();
}

#[test]
fn a_commit_in_a_checkout_named_from_the_home_folder_is_refused_too() {
    let world = World::new();
    let session = world.session("one");
    session.runs("ls", || {});
    git(&world.checkout(), &["switch", "-q", "topic"]);
    let mut hook = session.hook();
    hook.env("HOME", world.at(""));
    let sent = session.sends("git -C ~/checkout commit -m x");
    let said = session.hears("PreToolUse", &sent, &mut hook).unwrap();
    assert!(
        said.to_string().contains("main to the branch topic"),
        "{said}"
    );
    world.holds_without_a_fault();
}

#[test]
fn a_call_that_touches_no_git_runs_no_more_git_for_this_guard() {
    let world = World::new();
    let programs = world.at("programs");
    let asked = world.at("asked");
    std::fs::create_dir(&programs).unwrap();
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let counting = programs.join("git");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        asked.display(),
        real.display()
    );
    os::write_program(&counting, &script).unwrap();
    let path = std::env::join_paths(
        std::iter::once(programs).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let git_runs = |command: &str| {
        let session = world.session("one");
        let sent = session.sends(command);
        for event in ["PreToolUse", "PostToolUse"] {
            let mut hook = session.hook();
            session.hears(event, &sent, hook.env("PATH", &path));
        }
        let runs = std::fs::read_to_string(&asked).unwrap_or_default();
        let _ = std::fs::remove_file(&asked);
        runs
    };
    world
        .session("the state directory is made")
        .runs("ls", || {});
    assert_eq!(git_runs("ls"), "");
    git(&world.checkout(), &["switch", "-q", "topic"]);
    assert_eq!(git_runs("cargo test"), "");
    assert_ne!(
        git_runs(COMMIT),
        "",
        "the counting git is not the one asked"
    );
    world.holds_without_a_fault();
}
