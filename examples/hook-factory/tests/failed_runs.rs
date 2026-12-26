#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world};

const LAMP_IS_OUT_THEN_MUCH_MORE: &str = "echo 'the lamp is out'; seq 1 3000";
const IN_A_LANE: [(&str, &str); 3] = [("WF_UNIT", "1"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "1")];

struct World {
    services: StandIn,
    dir: tempfile::TempDir,
}

struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

fn guide(failed: &str, body: &str) -> String {
    format!("+++\ncue = \"When it applies.\"\nfailed = {failed}\n+++\n{body}\n")
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let world = World {
            services: StandIn::install(dir.path().join("services")).unwrap(),
            dir,
        };
        std::fs::create_dir(world.repo()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.put(
            "guides/lamp.md",
            &guide("{ output = \"lamp is out\" }", "Light it."),
        );
        world.put("folds.sh", &format!("{LAMP_IS_OUT_THEN_MUCH_MORE}; exit 1"));
        world.put("lints.sh", "exit 1");
        world.put("builds.sh", "exit 1");
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ran = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(self.repo())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn commits(&self) {
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", "first"]);
    }

    fn command(&self, args: &[&str]) -> Command {
        self.runs_program(env!("CARGO_BIN_EXE_hook-factory"), args)
    }

    fn runs_program(&self, program: &str, args: &[&str]) -> Command {
        let programs =
            std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect::<Vec<PathBuf>>();
        let first = self.services.dir().to_path_buf();
        let path = std::env::join_paths([first].into_iter().chain(programs)).unwrap();
        let mut command = command_in_world(program, self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("PATH", path)
            .env(RUNTIME_DIR_ENV, self.services.runtime_dir())
            .env("HOME", self.at(""))
            .env("XDG_CACHE_HOME", self.at("cache"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_GUIDES", "1")
            .env("HOOK_SCRIPTS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("T3CODE_THREAD_ID");
        for (name, _) in IN_A_LANE {
            command.env_remove(name);
        }
        command
    }

    fn runs(&self, args: &[&str]) -> Value {
        let ran = self.command(args).output().unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap_or(Value::Null)
    }

    fn serves(&self, vars: &[(&str, &str)]) -> Server {
        Server::of(self.command(&["mcp"]), vars)
    }

    fn serves_in_an_app_of_its_own(&self, vars: &[(&str, &str)]) -> Server {
        let app = [
            "-c",
            "\"$0\" mcp; exit $?",
            env!("CARGO_BIN_EXE_hook-factory"),
        ];
        Server::of(self.runs_program("sh", &app), vars)
    }

    fn serves_a_lane(&self, vars: &[(&str, &str)]) -> Server {
        self.commits();
        self.runs(&["tracker", "add", "fold a map"]);
        self.runs(&["tracker", "claim", "--holder", "lane"]);
        let tree = self.at("state/work/unit-1-a1");
        self.git(&["worktree", "add", "-q", tree.to_str().unwrap()]);
        let script = |name: &str| json!({"name": name, "command": ["sh", format!("{name}.sh")], "time_limit": "1m", "memory_max": null});
        let ask = json!({
            "prompt": "Fold.", "time_limit": "10m", "memory_max": null,
            "may_run": [script("folds"), script("lints")],
            "may_start": [script("builds")],
        });
        rusqlite::Connection::open(self.at("state/state.db"))
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 1, 'session', ?1, 0)",
                [ask.to_string()],
            )
            .unwrap();
        self.serves(&[&IN_A_LANE, vars].concat())
    }

    fn is_compacted(&self, session: &str) {
        self.hears(session, "SessionStart", &json!({"source": "compact"}));
    }

    fn hears(&self, session: &str, event: &str, fields: &Value) {
        let mut hook = self
            .command(&["hook", "claude-code"])
            .env("CLAUDE_PID", std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut input = json!({
            "session_id": session, "cwd": self.repo(), "hook_event_name": event,
        });
        let fields = fields.as_object().unwrap().clone();
        input.as_object_mut().unwrap().extend(fields);
        write!(hook.stdin.take().unwrap(), "{input}").unwrap();
        assert!(hook.wait().unwrap().success());
    }

    fn delivered(&self) -> Vec<Value> {
        logdb::Reader::open(&self.at("state/log.db"), None)
            .unwrap()
            .events(&logdb::Filter {
                name: Some(String::from("guide.delivered")),
                limit: 100,
                ..logdb::Filter::default()
            })
            .unwrap()
            .into_iter()
            .map(|event| event.fields)
            .collect()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.command(&["job", "sweep"]).output();
    }
}

impl Server {
    fn of(mut command: Command, vars: &[(&str, &str)]) -> Server {
        let mut child = command
            .envs(vars.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Server {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }

    fn ends(mut self) {
        drop(self.stdin.take());
        self.child.wait().unwrap();
    }

    fn call(&mut self, tool: &str, arguments: Value) -> String {
        let call = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments},
        });
        writeln!(self.stdin.as_mut().unwrap(), "{call}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"));
        let result = &reply["result"];
        assert_eq!(result["isError"], false, "{reply}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }

    fn checks(&mut self, check: &str) -> String {
        self.call("run_check", json!({"check": check, "restart": true}))
    }

    fn builds(&mut self) -> String {
        let started = self.call("start_job", json!({"name": "builds"}));
        let id: i64 = started
            .split("as job ")
            .nth(1)
            .and_then(|rest| rest.split('.').next()?.parse().ok())
            .unwrap_or_else(|| panic!("{started}"));
        self.call("job", json!({ "id": id }))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[track_caller]
fn ends_with(answer: &str, body: &str) {
    assert!(answer.ends_with(&format!("\n\n{body}")), "{answer}");
}

#[track_caller]
fn gives_nothing(answer: &str, says: &str) {
    assert!(
        answer.contains(says) && !answer.contains("Light it."),
        "{answer}"
    );
}

#[test]
fn a_failed_check_gives_the_guide_for_a_text_far_above_the_end_shown_once_with_a_unit_or_without() {
    for in_a_lane in [false, true] {
        let world = World::new();
        let mut server = if in_a_lane {
            world.serves_a_lane(&[])
        } else {
            world.serves(&[("CLAUDE_CODE_SESSION_ID", "s")])
        };
        let first = server.checks("folds");
        ends_with(&first, "Light it.");
        assert!(!first.contains("lamp is out"), "{first}");
        gives_nothing(&server.checks("folds"), "failed: exit 1");
        let delivered = world.delivered();
        let [delivered] = &delivered[..] else {
            panic!("{delivered:?}");
        };
        assert_eq!(delivered["guide"], "lamp");
        assert_eq!(delivered["cue"], "failed");
        assert_eq!(delivered["failed"], "folds");
        let unit = if in_a_lane { json!(1) } else { Value::Null };
        assert_eq!(delivered["unit"], unit);
    }
}

#[test]
fn a_pass_and_a_run_with_no_verdict_give_nothing_though_they_print_the_text() {
    let world = World::new();
    let mut server = world.serves(&[]);
    for (exit, says) in [(0, "passed"), (75, "gave no verdict")] {
        let script = format!("{LAMP_IS_OUT_THEN_MUCH_MORE}; exit {exit}");
        world.put("folds.sh", &script);
        gives_nothing(&server.checks("folds"), says);
        world.put("builds.sh", &script);
        gives_nothing(&server.builds(), &format!("exit {exit}"));
    }
    world.put(
        "builds.sh",
        &format!("{LAMP_IS_OUT_THEN_MUCH_MORE}; exit 1"),
    );
    ends_with(&server.builds(), "Light it.");
}

#[test]
fn a_guide_may_name_the_check_or_the_job_alone_or_with_a_text() {
    for in_a_lane in [false, true] {
        let world = World::new();
        world.put("guides/a.md", &guide("{ check = \"builds\" }", "Build."));
        let both = "{ check = \"lints\", output = \"lamp is out\" }";
        world.put("guides/b.md", &guide(both, "Lint."));
        world.put("guides/lamp.md", &guide("{ check = \"other\" }", "Other."));
        let mut server = if in_a_lane {
            world.serves_a_lane(&[])
        } else {
            world.serves(&[])
        };
        ends_with(&server.builds(), "Build.");
        for check in ["folds", "lints"] {
            let answer = server.checks(check);
            assert!(!answer.contains("Lint."), "{answer}");
        }
        assert_eq!(world.delivered().len(), 1);
    }
}

#[test]
fn a_conversation_gets_it_once_across_its_servers_and_again_after_a_compaction() {
    let world = World::new();
    let checks = |session: &str| {
        let vars = [("CLAUDE_CODE_SESSION_ID", session)];
        let mut server = world.serves_in_an_app_of_its_own(&vars);
        let answer = server.checks("folds");
        server.ends();
        answer
    };
    ends_with(&checks("s"), "Light it.");
    gives_nothing(&checks("s"), "failed: exit 1");
    ends_with(&checks("t"), "Light it.");
    world.is_compacted("s");
    ends_with(&checks("s"), "Light it.");
    gives_nothing(&checks("t"), "failed: exit 1");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_conversation_begun_by_a_clear_gets_it_too_from_the_server_that_outlived_the_one_before() {
    let world = World::new();
    world.put(
        "guides/lints.md",
        &guide("{ check = \"lints\" }\npaths = [\"lints.sh\"]", "Lint."),
    );
    let mut server = world.serves(&[("CLAUDE_CODE_SESSION_ID", "s")]);
    world.hears("s", "SessionStart", &json!({"source": "startup"}));
    ends_with(&server.checks("folds"), "Light it.");
    ends_with(&server.checks("lints"), "Lint.");
    world.hears("s", "SessionEnd", &json!({"reason": "clear"}));
    world.hears("t", "SessionStart", &json!({"source": "clear"}));
    ends_with(&server.checks("folds"), "Light it.");
    gives_nothing(&server.checks("folds"), "failed: exit 1");
    let edits = json!({
        "tool_name": "Edit",
        "tool_input": {"file_path": world.repo().join("lints.sh")},
        "tool_response": {},
    });
    world.hears("t", "PostToolUse", &edits);
    let answer = server.checks("lints");
    assert!(!answer.contains("Lint."), "the hook gave it: {answer}");
    world.is_compacted("t");
    ends_with(&server.checks("folds"), "Light it.");
    gives_nothing(&server.checks("folds"), "failed: exit 1");
    let mut given: Vec<String> = world
        .delivered()
        .iter()
        .map(|delivered| format!("{} to {}", delivered["guide"], delivered["session"]))
        .collect();
    given.sort_unstable();
    assert_eq!(
        given,
        [
            r#""lamp" to "s""#,
            r#""lamp" to "t""#,
            r#""lamp" to "t""#,
            r#""lints" to "s""#,
            r#""lints" to "t""#,
        ]
    );
}

#[test]
fn every_check_that_failed_in_one_answer_brings_its_guide() {
    let world = World::new();
    world.commits();
    world.put("guides/lints.md", &guide("{ check = \"lints\" }", "Lint."));
    let mut server = world.serves(&[]);
    let answer = server.call("run_check", json!({"check": "needed", "go_on": true}));
    let (_, guides) = answer.split_at(answer.len() - "Light it.\n\nLint.".len());
    let mut guides: Vec<&str> = guides.split("\n\n").collect();
    guides.sort_unstable();
    assert_eq!(guides, ["Light it.", "Lint."], "{answer}");
}

#[test]
fn a_units_session_gets_only_the_guides_its_factory_gives_it() {
    let world = World::new();
    let mut server = world.serves_a_lane(&[("HOOK_GUIDES", "one-for-units")]);
    gives_nothing(&server.checks("folds"), "failed: exit 1");
    assert!(world.delivered().is_empty());
}

#[test]
fn a_program_can_look_up_the_guides_for_a_failure() {
    let world = World::new();
    let named = |name: &str, output: &str| {
        guides::for_a_failure(&world.repo(), name, output.as_bytes())
            .unwrap()
            .into_iter()
            .map(|guide| guide.body)
            .collect::<Vec<_>>()
    };
    assert_eq!(named("folds", "one\nthe lamp is out\n"), ["Light it."]);
    assert_eq!(named("folds", "the lamp is lit"), [""; 0]);
}
