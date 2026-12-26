#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world};

const TOY: &str = "https://example.com/ada/toy.git";
const FOR_TOY: &str = "example.com/ada/toy/";
const INTRODUCED: &str =
    "A preference of the person who opened this session, from a guide of their own:\n\n";
const A_LANE: [(&str, &str); 3] = [("WF_UNIT", "1"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "1")];
const SETTLES_A_CONFLICT: [(&str, &str); 1] = [("WF_STARTED_OUTSIDE_A_UNIT", "1")];
const OPENED: [(&str, &str); 0] = [];

struct World(tempfile::TempDir);

fn guide(calls: &str, body: &str) -> String {
    format!("+++\ncue = \"A velvet cue.\"\n{calls}\n+++\n{body}\n")
}

fn paths(body: &str) -> String {
    guide("paths = [\"src/**\"]", body)
}

impl World {
    fn new() -> World {
        let world = World(tempfile::tempdir().unwrap());
        world.clones("repo", TOY);
        world.put("repo/guides/top.md", &paths("Share."));
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.at(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn keeps(&self, name: &str, text: &str) {
        self.put(&format!("config/wf/guides/{name}.md"), text);
    }

    fn git(&self, repo: &str, args: &[&str]) {
        let ran = command_in_world("git", self.0.path())
            .args(args)
            .current_dir(self.at(repo))
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn clones(&self, repo: &str, remote: &str) {
        std::fs::create_dir(self.at(repo)).unwrap();
        self.git(repo, &["init", "-q", "-b", "main"]);
        self.git(repo, &["remote", "add", "origin", remote]);
    }

    fn command(&self, repo: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.0.path());
        command
            .args(args)
            .current_dir(self.at(repo))
            .env("HOME", self.at(""))
            .env("XDG_CACHE_HOME", self.at("cache"))
            .env("XDG_CONFIG_HOME", self.at("config"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_GUIDES", "1")
            .env("HOOK_SCRIPTS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in ["CLAUDE_PID", "CLAUDE_CODE_SESSION_ID", "T3CODE_THREAD_ID"]
            .into_iter()
            .chain(A_LANE.map(|(name, _)| name))
            .chain(SETTLES_A_CONFLICT.map(|(name, _)| name))
        {
            command.env_remove(name);
        }
        command
    }

    fn hears(&self, repo: &str, vars: &[(&str, &str)], session: &str, input: &Value) -> String {
        let mut input = input.clone();
        input["session_id"] = json!(session);
        input["cwd"] = json!(self.at(repo));
        let mut hook = self.command(repo, &["hook", "claude-code"]);
        let mut child = hook.envs(vars.iter().copied()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        if output.stdout.is_empty() {
            return String::new();
        }
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        let held = answer["reason"].as_str();
        held.or(answer["hookSpecificOutput"]["additionalContext"].as_str())
            .unwrap()
            .to_owned()
    }

    fn edits(&self, repo: &str, vars: &[(&str, &str)], session: &str) -> String {
        let edit = json!({
            "hook_event_name": "PostToolUse", "tool_name": "Edit",
            "tool_input": {"file_path": self.at(repo).join("src/x.rs")},
        });
        self.hears(repo, vars, session, &edit)
    }

    fn guides(&self, args: &[&str]) -> String {
        let args = [&["guides"], args].concat();
        let ran = self.command("repo", &args).output().unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn guides_as_json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.guides(&[args, &["--json"]].concat())).unwrap()
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        let log = logdb::Reader::open(&self.at("state/log.db"), None).unwrap();
        let filter = logdb::Filter {
            name: Some(name.to_owned()),
            limit: 100,
            ..logdb::Filter::default()
        };
        let rows = log.events(&filter).unwrap().into_iter();
        rows.map(|event| event.fields).collect()
    }

    fn log_leaves_out(&self, words: &[&str]) {
        let log = logdb::Reader::open(&self.at("state/log.db"), None).unwrap();
        let rows = log
            .query("SELECT name, fields FROM event UNION ALL SELECT name, fields FROM span")
            .unwrap()
            .rows;
        let rows = serde_json::to_string(&rows).unwrap();
        for word in words {
            assert!(!rows.contains(word), "{word}: {rows}");
        }
    }
}

fn own(body: &str) -> String {
    format!("{INTRODUCED}{body}")
}

#[test]
fn a_session_a_person_opened_gets_their_guides_after_the_repos_and_a_lanes_gets_none() {
    let world = World::new();
    world.keeps("top", &paths("Be brief."));
    world.keeps(&format!("{FOR_TOY}top"), &paths("Ask before a push."));
    let told = world.edits("repo", &OPENED, "s");
    let expected = [
        "Share.".to_owned(),
        own("Ask before a push."),
        own("Be brief."),
    ]
    .join("\n\n");
    assert_eq!(told, expected);
    assert_eq!(world.edits("repo", &OPENED, "s"), "", "once each");
    assert_eq!(world.edits("repo", &A_LANE, "lane"), "Share.");
    let told: Vec<Value> = world
        .logged("guide.delivered")
        .iter()
        .map(|row| json!([row["session"], row["guide"], row["personal"]]))
        .collect();
    assert_eq!(
        told,
        [
            json!(["s", "top", null]),
            json!(["s", "top", "this_repo"]),
            json!(["s", "top", "every_repo"]),
            json!(["lane", "top", null]),
        ]
    );
    let used = world.guides_as_json(&["used"]);
    assert_eq!(used["guides"][0]["delivered"], 2, "{used}");
}

#[test]
fn a_session_the_harness_started_outside_a_unit_gets_the_repos_guides_and_not_a_persons() {
    let world = World::new();
    world.keeps("brief", &paths("Be brief."));
    let calls = "finished = { changed = [\"src/**\"], untouched = [\"mobile/**\"] }";
    world.keeps("phone", &guide(calls, "Try it on a phone."));
    let stop = json!({"hook_event_name": "Stop", "stop_hook_active": false});
    let told_and_held = |vars: &[(&str, &str)], session: &str| {
        let shell = |event: &str| {
            let call = json!({
                "hook_event_name": event, "tool_name": "Bash", "tool_use_id": "t",
                "tool_input": {"command": "python3 fix.py"}, "tool_response": {},
            });
            world.hears("repo", vars, session, &call)
        };
        assert_eq!(shell("PreToolUse"), "");
        world.put("repo/src/x.rs", session);
        [
            shell("PostToolUse"),
            world.hears("repo", vars, session, &stop),
        ]
    };
    assert_eq!(
        told_and_held(&SETTLES_A_CONFLICT, "settles"),
        ["Share.", ""]
    );
    assert_eq!(
        told_and_held(&OPENED, "opened"),
        [
            format!("Share.\n\n{}", own("Be brief.")),
            own("Try it on a phone."),
        ]
    );
    let mut lists = world.command("repo", &["guides", "list"]);
    let listed = lists.envs(SETTLES_A_CONFLICT).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let listed = String::from_utf8(listed.stdout).unwrap();
    assert!(!listed.contains("Your own"), "{listed}");
}

#[test]
fn checkouts_of_one_remote_share_a_folder_and_one_of_another_remote_does_not() {
    let world = World::new();
    world.keeps(&format!("{FOR_TOY}push"), &paths("Ask before a push."));
    world.clones("again", "git@example.com:Ada/Toy");
    world.clones("other", "https://example.com/ada/other");
    world.clones("nowhere", TOY);
    world.git("nowhere", &["remote", "remove", "origin"]);
    let own = own("Ask before a push.");
    let told = world.edits("repo", &OPENED, "a");
    assert_eq!(told, format!("Share.\n\n{own}"));
    assert_eq!(world.edits("again", &OPENED, "b"), own);
    assert_eq!(world.edits("other", &OPENED, "c"), "");
    assert_eq!(world.edits("nowhere", &OPENED, "d"), "");
}

#[test]
fn every_kind_of_cue_brings_a_personal_guide_only_to_a_session_a_person_opened() {
    let world = World::new();
    world.put("repo/src/x.rs", "");
    let after = |tool: &str, input: Value| {
        json!({
            "hook_event_name": "PostToolUse", "tool_name": tool, "tool_use_id": "t",
            "tool_input": input, "tool_response": {},
        })
    };
    let prompt = json!({"hook_event_name": "UserPromptSubmit", "prompt": "Cut a release now"});
    let read = after(
        "Read",
        json!({"file_path": world.at("repo").join("src/x.rs")}),
    );
    for (name, calls, input) in [
        ("said", "words = [\"cut a release\"]", prompt),
        (
            "ran",
            "commands = [\"git status\"]",
            after("Bash", json!({"command": "git status --short"})),
        ),
        ("read", "reads = [\"src/**\"]", read),
    ] {
        world.keeps(name, &guide(calls, "Hum quietly."));
        let told = world.hears("repo", &A_LANE, "lane", &input);
        assert_eq!(told, "", "{name}");
        let told = world.hears("repo", &OPENED, "s", &input);
        assert_eq!(told, own("Hum quietly."), "{name}");
    }
    let given = world.logged("guide.delivered");
    assert_eq!(given.len(), 3, "{given:?}");
    world.log_leaves_out(&["Hum", "velvet", "cut a release"]);
    assert!(given.iter().all(|row| row["command"].is_null()));
}

#[test]
fn a_persons_reminder_holds_their_session_at_its_stop_once() {
    let world = World::new();
    let calls = "finished = { changed = [\"web/**\"], untouched = [\"mobile/**\"] }";
    world.keeps("both", &guide(calls, "Try it on a phone."));
    let shell = |event: &str| {
        json!({
            "hook_event_name": event, "tool_name": "Bash", "tool_use_id": "t",
            "tool_input": {"command": "python3 fix.py"}, "tool_response": {},
        })
    };
    assert_eq!(world.hears("repo", &OPENED, "s", &shell("PreToolUse")), "");
    world.put("repo/web/a.ts", "changed");
    assert_eq!(world.hears("repo", &OPENED, "s", &shell("PostToolUse")), "");
    let stop = json!({"hook_event_name": "Stop", "stop_hook_active": false});
    let held = world.hears("repo", &OPENED, "s", &stop);
    assert_eq!(held, own("Try it on a phone."));
    assert_eq!(world.hears("repo", &OPENED, "s", &stop), "");
}

#[test]
fn a_file_changed_in_the_shell_brings_a_persons_guide() {
    let world = World::new();
    world.keeps("brief", &paths("Be brief."));
    let shell = |event: &str| {
        json!({
            "hook_event_name": event, "tool_name": "Bash", "tool_use_id": "t",
            "tool_input": {"command": "python3 fix.py"}, "tool_response": {},
        })
    };
    assert_eq!(world.hears("repo", &OPENED, "s", &shell("PreToolUse")), "");
    world.put("repo/src/x.rs", "changed");
    let told = world.hears("repo", &OPENED, "s", &shell("PostToolUse"));
    assert_eq!(told, format!("Share.\n\n{}", own("Be brief.")));
}

#[test]
fn a_failed_check_brings_a_persons_guide_and_the_log_holds_none_of_its_text() {
    let world = World::new();
    let services = StandIn::install(world.at("services")).unwrap();
    world.keeps(
        "lamp",
        &guide("failed = { check = \"folds\" }", "Hum quietly."),
    );
    world.put("repo/folds.sh", "exit 1");
    let programs = std::env::var_os("PATH").unwrap();
    let path = [services.dir().to_path_buf()]
        .into_iter()
        .chain(std::env::split_paths(&programs));
    let mut server = world
        .command("repo", &["mcp"])
        .env("PATH", std::env::join_paths(path).unwrap())
        .env(RUNTIME_DIR_ENV, services.runtime_dir())
        .spawn()
        .unwrap();
    let asked = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "run_check", "arguments": {"check": "folds"}},
    });
    let mut stdin = server.stdin.take().unwrap();
    writeln!(stdin, "{asked}").unwrap();
    let mut said = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut said)
        .unwrap();
    drop(stdin);
    assert!(server.wait().unwrap().success());
    let said: Value = serde_json::from_str(&said).unwrap();
    let text = said["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.ends_with(&own("Hum quietly.")), "{text}");
    assert_eq!(world.logged("guide.delivered")[0]["guide"], "lamp");
    world.log_leaves_out(&["Hum", "velvet", "preference of the person"]);
}

#[test]
fn of_a_document_a_personal_guide_names_the_log_keeps_neither_text_nor_name() {
    let world = World::new();
    world.put("repo/docs/hum.md", "# One\n\nHum.\n\n# Two\n\nSing.\n");
    let area = |glob: &str, part: &str| {
        format!("[[areas]]\npaths = [\"{glob}\"]\nfrom = \"docs/hum.md#{part}\"")
    };
    let areas = format!("{}\n{}", area("src/**", "one"), area("src/x.rs", "two"));
    world.keeps("areas", &guide(&areas, ""));
    let told = world.edits("repo", &OPENED, "s");
    for part in ["# One\n\nHum.", "# Two\n\nSing."] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert_eq!(world.edits("repo", &OPENED, "s"), "");
    world.log_leaves_out(&["docs/hum.md", "Hum", "Sing"]);
}

#[test]
fn a_personal_guide_gives_way_to_the_repos_and_is_then_named_as_the_persons() {
    let world = World::new();
    let long = ["word"; 200].join(" ");
    world.put("repo/guides/a.md", &paths(&long));
    world.put("repo/guides/top.md", &paths(&long));
    world.keeps("brief", &guide("paths = [\"src/x.rs\"]", "Be brief."));
    let told = world.edits("repo", &OPENED, "s");
    let file = world.at("config/wf/guides/brief.md");
    let named = format!(
        "Read {}, a preference of the person who opened this session, if this applies, since there is no room for it here: A velvet cue.",
        file.display()
    );
    assert_eq!(told, [long.as_str(), &long, &named].join("\n\n"));
    let held_back = world.logged("guide.held_back");
    assert_eq!(held_back[0]["personal"], "every_repo");
    assert_eq!(held_back[0]["file"], Value::Null);
    world.log_leaves_out(&["velvet"]);
}

#[test]
fn a_list_shows_them_apart_json_only_when_asked_and_the_check_ignores_them() {
    let world = World::new();
    let without = world.guides(&["list"]);
    let checked = world.guides(&["check"]);
    assert!(!without.contains("Your own"), "{without}");
    world.keeps("top", &paths("Be brief."));
    world.keeps(&format!("{FOR_TOY}broken"), "No front matter.");
    assert_eq!(world.guides(&["check"]), checked);
    let listed = world.guides(&["list"]);
    let (repos, own) = listed.split_once("Your own, which").unwrap();
    assert_eq!(repos, without.trim_end().to_owned() + "\n");
    assert!(own.contains("config/wf/guides/top.md"), "{own}");
    assert!(own.contains("broken.md: it has no front matter"), "{own}");

    let json = world.guides_as_json(&["list"]);
    assert_eq!(json["personal"], Value::Null);
    assert!(!json.to_string().contains("Be brief."), "{json}");
    assert_eq!(json["guides"].as_array().unwrap().len(), 1);
    let asked = world.guides_as_json(&["list", "--personal"]);
    let personal = &asked["personal"];
    assert_eq!(asked["guides"], json["guides"]);
    assert_eq!(personal["guides"][0]["guide"]["body"], "Be brief.");
    assert_eq!(personal["faults"].as_array().unwrap().len(), 1);
    let folder = world.at("config/wf/guides/example.com/ada/toy");
    assert_eq!(personal["this_repo"], json!(folder));

    let in_a_lane = |args: &[&str]| {
        let mut command = world.command("repo", args);
        command.envs(A_LANE).output().unwrap()
    };
    let listed = in_a_lane(&["guides", "list"]);
    assert!(listed.status.success(), "{listed:?}");
    assert_eq!(String::from_utf8(listed.stdout).unwrap(), without);
    let refused = in_a_lane(&["guides", "list", "--personal"]);
    assert!(!refused.status.success(), "{refused:?}");
}

#[test]
fn with_no_folder_of_their_own_nothing_changes_and_none_is_made() {
    let world = World::new();
    assert_eq!(world.edits("repo", &OPENED, "s"), "Share.");
    assert_eq!(
        world.logged("guide.delivered"),
        [json!({
            "session": "s", "guide": "top", "cue": "paths", "path": "src/x.rs", "body_words": 1,
        })]
    );
    world.guides(&["list", "--personal"]);
    assert!(!world.at("config").exists());
}

#[test]
fn a_private_guide_reaches_a_session_a_person_opened_and_a_name_the_repo_has_too_is_a_mistake() {
    let world = World::new();
    world.put("repo/.wf/.gitignore", "*\n");
    world.put(
        "repo/.wf/private/guides/brief.md",
        &paths("Be brief in private."),
    );
    let told = world.edits("repo", &OPENED, "s");
    assert!(told.contains("Be brief in private."), "{told}");
    let told = world.edits("repo", &A_LANE, "lane");
    assert!(!told.contains("in private"), "{told}");
    assert!(!world.guides(&["list"]).contains("same name"));

    world.put("repo/.wf/private/guides/top.md", &paths("Mine."));
    let listed = world.guides(&["list"]);
    for file in ["repo/.wf/private/guides/top.md", "repo/guides/top.md"] {
        let file = world.at(file).display().to_string();
        assert!(listed.contains(&file), "{file}: {listed}");
    }
    assert!(listed.contains("has the same name"), "{listed}");
}
