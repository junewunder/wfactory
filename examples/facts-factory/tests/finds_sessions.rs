#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use test_services::command_in_world;

const NONE: [&str; 0] = [];
const READ_IT: &str = "the file has a xylophone in it";
const SECRET: &str = "hunter2-and-more";

struct World {
    dir: tempfile::TempDir,
}

fn typed(text: &str) -> Value {
    json!({"type": "user", "message": {"content": text}})
}

fn says(text: &str) -> Value {
    json!({"type": "assistant", "message": {
        "model": "a-model", "stop_reason": "end_turn",
        "content": [{"type": "text", "text": text}]
    }})
}

fn calls(id: &str, tool: &str, input: Value) -> Value {
    json!({"type": "assistant", "message": {
        "model": "a-model", "stop_reason": "tool_use",
        "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]
    }})
}

fn answered(id: &str, failed: bool, output: &str) -> Value {
    json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": output}
    ]}})
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in [world.root(), world.state(), world.projects()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        world.git(&["init", "-q", "-b", "main"]);
        world.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
        world.commits("seed", "2025-01-01T00:00:00Z");
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn root(&self) -> PathBuf {
        self.at("repo")
    }

    fn state(&self) -> PathBuf {
        self.at("state")
    }

    fn projects(&self) -> PathBuf {
        self.at("claude")
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.root()))
    }

    fn transcript(&self, session: &str) -> PathBuf {
        self.projects().join(format!("{session}.jsonl"))
    }

    fn indexed(&self, session: &str) -> PathBuf {
        self.state()
            .join(facts::SEARCH_INDEX.path)
            .join(format!("{session}.json"))
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_at("2025-01-01T00:00:00Z", args)
    }

    fn git_at(&self, date: &str, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_COMMITTER_DATE", date)
            .current_dir(self.root())
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commits(&self, subject: &str, date: &str) -> String {
        self.git_at(date, &["commit", "-q", "--allow-empty", "-m", subject]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn goes_on(&self, session: &str, day: u32, lines: &[Value]) {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.transcript(session))
            .unwrap();
        for (second, line) in lines.iter().enumerate() {
            let mut line = line.clone();
            line["uuid"] = json!(format!("{session}-{day}-{second}"));
            line["sessionId"] = json!(session);
            line["entrypoint"] = json!("cli");
            line["cwd"] = json!(self.root());
            line["timestamp"] = json!(format!("2026-01-{day:02}T00:00:{second:02}Z"));
            writeln!(file, "{line}").unwrap();
        }
    }

    fn factory(&self) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.dir.path());
        command
            .current_dir(self.root())
            .env("WF_STATE_DIR", self.state())
            .env(lane::CONFIG_DIR_VAR, self.at("claude"))
            .env_remove(lane::CLAUDE_SESSION_VAR)
            .env_remove(lane::T3_THREAD_VAR)
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        command
    }

    fn ran(&self, args: &[&str]) -> Output {
        self.factory().args(args).output().unwrap()
    }

    fn prints(&self, args: &[&str]) -> String {
        let output = self.ran(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn finds(&self, asked: &[&str]) -> Value {
        let args = [&["facts", "find", "--json"], asked].concat();
        serde_json::from_str(&self.prints(&args)).unwrap()
    }

    fn ids(&self, asked: &[&str]) -> Vec<String> {
        ids_in(&self.finds(asked))
    }
}

fn ids_in(found: &Value) -> Vec<String> {
    let sessions = found["sessions"].as_array().unwrap();
    let ids = sessions.iter().map(|found| found["session"].as_str());
    ids.map(|id| id.unwrap().to_owned()).collect()
}

fn holds(file: &Path, text: &str) -> bool {
    std::fs::read_to_string(file).unwrap().contains(text)
}

#[test]
fn a_session_where_the_word_was_typed_is_found_and_ten_that_only_read_it_are_not() {
    let world = World::new();
    world.goes_on("asked", 1, &[typed("tune the Xylophone"), says("Done.")]);
    let readers: Vec<String> = (0..10).map(|n| format!("reader-{n}")).collect();
    for reader in &readers {
        world.goes_on(
            reader,
            2,
            &[
                typed("look around"),
                calls("c1", "Bash", json!({"command": "cat xylophone.txt"})),
                answered("c1", false, READ_IT),
                calls("c2", "Read", json!({"file_path": "xylophone.txt"})),
                answered("c2", false, READ_IT),
                says("Nothing to change."),
            ],
        );
        assert!(holds(&world.transcript(reader), "xylophone"));
    }

    let found = world.finds(&["xylophone"]);

    assert_eq!(ids_in(&found), ["asked"]);
    let asked = &found["sessions"][0];
    assert_eq!(asked["request"], "tune the Xylophone");
    assert_eq!(
        asked["matched"],
        json!([{"where": "typed", "line": "tune the Xylophone"}])
    );
    assert_eq!(asked["last_event"], "2026-01-01T00:00:01Z");
    let resume = format!("cd {} && claude --resume asked", world.root().display());
    assert_eq!(asked["resume"], json!(resume));
    let words = world.prints(&["facts", "find", "xylophone"]);
    for said in ["2026-01-01T00:00:01Z", "typed by the person", &resume] {
        assert!(words.contains(said), "no {said} in: {words}");
    }
    for reader in &readers {
        assert!(!holds(&world.indexed(reader), "xylophone"));
    }
}

#[test]
fn sessions_with_both_words_come_first_and_then_what_was_typed_made_and_said() {
    let world = World::new();
    world.goes_on("both", 1, &[typed("fold it"), says("The paper is flat.")]);
    world.goes_on("both-turned", 2, &[typed("paper to fold")]);
    world.goes_on("typed", 3, &[typed("staple the paper")]);
    world.goes_on(
        "made",
        4,
        &[
            typed("go on"),
            calls("c1", "Write", json!({"file_path": "src/paper.rs"})),
            answered("c1", false, "written"),
        ],
    );
    world.goes_on(
        "said",
        5,
        &[
            typed("and now?"),
            says("The paper is in the way."),
            says("The paper is gone."),
            typed("thanks"),
            says("Bye."),
        ],
    );
    world.goes_on(
        "said-on-the-way",
        6,
        &[typed("well"), says("Paper first."), says("Finished.")],
    );
    let first = ["both-turned", "both", "typed", "made", "said"];
    assert_eq!(world.ids(&["fold", "paper"]), first);
    assert_eq!(world.ids(&["paper fold"]), first);
}

#[test]
fn a_second_search_opens_only_the_transcripts_that_grew_and_reads_what_was_appended() {
    let world = World::new();
    let edits = |id: &str, file: &str| calls(id, "Edit", json!({"file_path": file}));
    world.goes_on("one", 1, &[typed("begin"), edits("c1", "src/late.rs")]);
    world.goes_on("two", 1, &[typed("begin")]);
    let opened = |found: &Value| found["transcripts"].clone();
    let counted = |read: u64| json!({"read": read, "known": 2, "could_not_be_read": []});
    let first = world.finds(&["begin"]);
    assert_eq!((ids_in(&first).len(), opened(&first)), (2, counted(2)));
    let second = world.finds(&["--file", "src/late.rs"]);
    assert_eq!((ids_in(&second).len(), opened(&second)), (0, counted(0)));

    let left_as_it_was = "[".repeat(5);
    let before = std::fs::read_to_string(world.transcript("one")).unwrap();
    let changed_in_place = before.replacen("begin", &left_as_it_was, 1);
    std::fs::write(world.transcript("one"), changed_in_place).unwrap();
    world.goes_on(
        "one",
        2,
        &[
            answered("c1", false, "edited"),
            edits("c2", "src/refused.rs"),
            answered("c2", true, "no such text"),
            says("It is late."),
        ],
    );
    let third = world.finds(&["--file", "late.rs"]);
    assert_eq!(
        (ids_in(&third), opened(&third)),
        (vec!["one".into()], counted(1))
    );
    assert_eq!(
        world.ids(&["begin"]).len(),
        2,
        "what was read is not read again"
    );
    assert_eq!(world.ids(&["--file", "refused.rs"]), NONE);

    let mut half = OpenOptions::new()
        .append(true)
        .open(world.transcript("two"))
        .unwrap();
    let line = json!({
        "type": "user", "uuid": "u", "sessionId": "two", "entrypoint": "cli",
        "timestamp": "2026-01-03T00:00:00Z", "message": {"content": "whole again"}
    })
    .to_string();
    let (start, end) = line.split_at(line.len() - 12);
    half.write_all(start.as_bytes()).unwrap();
    assert_eq!(world.ids(&["again"]), NONE);
    writeln!(half, "{end}").unwrap();
    assert_eq!(world.ids(&["again"]), ["two"]);

    std::fs::remove_file(world.transcript("two")).unwrap();
    world.goes_on("two", 4, &[typed("anew")]);
    assert_eq!(world.ids(&["anew"]), ["two"]);
    assert_eq!(
        world.ids(&["again"]),
        NONE,
        "a rewritten transcript is read anew"
    );
}

#[test]
fn the_session_that_asks_is_left_out_and_a_deleted_transcript_says_that_its_text_is_gone() {
    let world = World::new();
    for session in ["asks", "deleted"] {
        world.goes_on(session, 1, &[typed("where is the xylophone")]);
    }
    let mut asks = world.factory();
    asks.args(["facts", "find", "xylophone", "--json"])
        .env(lane::CLAUDE_SESSION_VAR, "asks");
    let found: Value = serde_json::from_slice(&asks.output().unwrap().stdout).unwrap();
    assert_eq!(ids_in(&found), ["deleted"]);
    assert_eq!(found["sessions"][0]["text_is_gone"], false);
    assert!(!world.indexed("asks").exists());

    std::fs::remove_file(world.transcript("deleted")).unwrap();

    let found = world.finds(&["xylophone"]);
    let gone = found["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|found| found["session"] == "deleted")
        .unwrap();
    assert_eq!(
        (&gone["text_is_gone"], &gone["resume"], &gone["request"]),
        (&json!(true), &Value::Null, &json!("where is the xylophone"))
    );
    let words = world.prints(&["facts", "find", "xylophone"]);
    assert!(words.contains("its text is gone"), "{words}");
}

#[test]
fn a_session_is_found_by_a_file_a_commit_and_an_issue() {
    let world = World::new();
    let quiet = world.commits("Fold the map (#7)", "2026-01-02T00:00:02Z");
    let others = world.commits("Not its own", "2026-01-02T00:00:02Z");
    let file = world.root().join("src/map.rs");
    world.goes_on(
        "printed",
        1,
        &[
            typed("see https://github.com/o/r/issues/12 and other/one#13"),
            calls("c1", "Bash", json!({"command": "git commit -m 'Draw it'"})),
            answered("c1", false, "[main 0a1b2c3] Draw it\n 1 file changed"),
        ],
    );
    world.goes_on(
        "quiet",
        2,
        &[
            typed("go on"),
            calls("c0", "Edit", json!({"file_path": file})),
            calls(
                "c1",
                "Bash",
                json!({"command": "git commit -qm 'Fold the map (#7)'"}),
            ),
            answered("c0", false, "edited"),
            answered("c1", false, ""),
        ],
    );
    let absolute = file.display().to_string();
    for (asked, found) in [
        (["--commit", "0a1b2c3"], &["printed"][..]),
        (["--commit", &quiet], &["quiet"]),
        (["--commit", &quiet[..8]], &["quiet"]),
        (["--commit", &others], &[]),
        (["--file", "map.rs"], &["quiet"]),
        (["--file", "./src/map.rs"], &["quiet"]),
        (["--file", &absolute], &["quiet"]),
        (["--file", "ap.rs"], &[]),
        (["--issue", "12"], &["printed"]),
        (["--issue", "#12"], &["printed"]),
        (["--issue", "o/r#12"], &["printed"]),
        (["--issue", "7"], &["quiet"]),
        (["--issue", "13"], &[]),
        (["--issue", "other/one#13"], &["printed"]),
        (["--issue", "1"], &[]),
    ] {
        assert_eq!(world.ids(&asked), found, "{asked:?}");
    }
    assert_eq!(world.ids(&["fold", "--issue", "12"]), NONE);
    assert_eq!(world.ids(&["fold", "--issue", "7"]), ["quiet"]);
    for (asked, said) in [
        (&["--commit", "no-such"][..], "names no commit"),
        (&["--issue", "soon"], "names no issue"),
        (&[" "], "nothing to look for"),
        (&[], "required"),
    ] {
        let refused = world.ran(&[&["facts", "find"], asked].concat());
        let why = String::from_utf8(refused.stderr).unwrap();
        assert!(!refused.status.success() && why.contains(said), "{why}");
    }
}

#[test]
fn what_a_subagent_changed_is_its_sessions_and_what_it_was_told_and_said_is_not() {
    let world = World::new();
    world.goes_on("one", 1, &[typed("tidy up"), says("Tidied.")]);
    let subagents = world.projects().join("one").join("subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    let lines = [
        typed("sweep the xylophone"),
        calls("s1", "Edit", json!({"file_path": "src/broom.rs"})),
        answered("s1", false, "edited"),
        says("The xylophone is swept."),
    ];
    let lines = lines.map(|mut line| {
        line["uuid"] = json!("u");
        line["sessionId"] = json!("one");
        line["isSidechain"] = json!(true);
        line["timestamp"] = json!("2026-01-01T00:00:01Z");
        format!("{line}\n")
    });
    std::fs::write(subagents.join("agent-a1.jsonl"), lines.concat()).unwrap();
    assert_eq!(world.ids(&["--file", "src/broom.rs"]), ["one"]);
    assert_eq!(world.ids(&["xylophone"]), NONE);
}

#[test]
fn a_lanes_session_is_found_by_the_issue_of_its_unit_and_its_prompt_is_not_searched() {
    let world = World::new();
    let new = wf::NewUnit {
        title: "Tune the piano",
        body: "",
        kind: "issue",
        needs: &[],
        starts_from: None,
        payload: None,
        labels: &[],
        priority: 0,
    };
    let unit = wf::ensure_unit(&world.state(), "github:o/r#42", &new)
        .unwrap()
        .id()
        .0;
    let log = wf::log_path(&world.state());
    drop(logdb::open(&log, "fixture".into(), |error| panic!("{error}")).unwrap());
    let ended = json!({"unit": unit, "attempt": 1, "job": 70, "session": "lanes", "said": "done"});
    Connection::open(&log)
        .unwrap()
        .execute(
            "INSERT INTO event (at, level, target, name, invocation, fields)
             VALUES (0, 'INFO', 'lane', 'session.ended', 'fixture', ?1)",
            params![ended.to_string()],
        )
        .unwrap();
    let asked = typed("You work on a xylophone");
    world.goes_on("lanes", 1, &[asked, says("The strings are tight.")]);

    let found = world.finds(&["--issue", "42"]);

    assert_eq!(ids_in(&found), ["lanes"]);
    assert_eq!(found["sessions"][0]["request"], "Tune the piano");
    assert_eq!(found["sessions"][0]["matched"][0]["where"], "unit");
    assert_eq!(world.ids(&["strings"]), ["lanes"]);
    assert_eq!(world.ids(&["xylophone"]), NONE);
}

#[test]
fn the_index_is_its_owners_alone_and_holds_no_secret_also_while_a_commit_is_under_way() {
    let world = World::new();
    std::fs::write(world.root().join(".gitignore"), ".env\n").unwrap();
    std::fs::write(world.root().join(".env"), format!("DOOR={SECRET}\n")).unwrap();
    let commit = format!("git commit -qm 'open with {SECRET}'");
    world.goes_on(
        "one",
        1,
        &[
            typed(&format!("open the door with {SECRET}")),
            says(&format!("I used {SECRET}.")),
            calls("c1", "Bash", json!({"command": commit})),
        ],
    );
    let found = world.finds(&["door"]);
    assert!(!found.to_string().contains(SECRET), "{found}");
    assert_eq!(
        found["sessions"][0]["request"],
        "open the door with (hidden)"
    );
    let index = world.indexed("one");
    assert!(!holds(&index, SECRET));
    let mode = |path: &Path| {
        File::open(path)
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
    };
    assert_eq!(mode(&index) & 0o777, 0o600);
    assert_eq!(mode(index.parent().unwrap()) & 0o777, 0o700);
}

#[test]
fn a_session_asks_with_the_tool_its_factory_offers() {
    let world = World::new();
    world.goes_on("one", 1, &[typed("tune the xylophone")]);
    let mut server = world
        .factory()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let asks = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}
        }}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "find_session", "arguments": {"words": "xylophone"}
        }}),
    ];
    let mut stdin = server.stdin.take().unwrap();
    for ask in asks {
        writeln!(stdin, "{ask}").unwrap();
    }
    let answer = BufReader::new(server.stdout.take().unwrap())
        .lines()
        .map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap())
        .find(|answer| answer["id"] == 2)
        .unwrap()
        .to_string();
    drop(stdin);
    server.wait().unwrap();
    assert!(answer.contains("claude --resume one"), "{answer}");
}

#[test]
fn sessions_are_forgotten_outside_a_checkout_when_the_app_keeps_no_transcripts() {
    let world = World::new();
    let mut forgets = world.factory();
    forgets
        .args(["facts", "forget", "--all"])
        .current_dir(world.at("state"))
        .env(lane::CONFIG_DIR_VAR, world.at("nowhere"));
    let output = forgets.output().unwrap();
    assert!(output.status.success(), "{output:?}");
}
