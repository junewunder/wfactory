#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use rusqlite::Connection;
use serde_json::{Value, json};
use test_services::command_in_world;

const OWN: &str = "0a1b2c3d-0000-4000-8000-0000000000aa";
const CHAT: &str = "0c1b2c3d-0000-4000-8000-000000000001";
const OWN_CHAT: &str = "0c1b2c3d-0000-4000-8000-000000000002";
const LAUNCHED_CHAT: &str = "0c1b2c3d-0000-4000-8000-000000000003";
const UNKNOWN: &str = "0a1b2c3d-0000-4000-8000-0000000000ff";
const EARLIER_SESSIONS: usize = 12;
const THIS_WEEK: &str = "2026-01-05";
const PROMPT: &str = "add a private greeting";
const EDITED: &str = "before_the_first_edit";
const UNEDITED: &str = "without_an_edit";

fn earlier(n: usize) -> String {
    format!("0b1b2c3d-0000-4000-8000-{n:012}")
}

struct World {
    dir: tempfile::TempDir,
}

struct Session {
    lines: Vec<Value>,
    entrypoint: &'static str,
    second: usize,
}

impl Session {
    fn asked(prompt: &str) -> Session {
        let mut session = Session {
            lines: Vec::new(),
            entrypoint: "cli",
            second: 0,
        };
        session.line(0, json!({"type": "user", "message": {"content": prompt}}));
        session
    }

    fn new() -> Session {
        Session::asked(PROMPT)
    }

    fn line(&mut self, after: usize, mut line: Value) {
        self.second += after;
        let n = self.lines.len();
        let (hour, minute, second) = (
            10 + self.second / 3600,
            self.second / 60 % 60,
            self.second % 60,
        );
        line["uuid"] = json!(format!("line-{n}"));
        line["sessionId"] = json!("one");
        line["cwd"] = json!("/w");
        line["entrypoint"] = json!(self.entrypoint);
        line["timestamp"] = json!(format!("T{hour:02}:{minute:02}:{second:02}Z"));
        self.lines.push(line);
    }

    fn reply(&mut self, after: usize, content: &Value) {
        let id = format!("reply-{}", self.lines.len());
        let stop = if content["type"] == "tool_use" {
            "tool_use"
        } else {
            "end_turn"
        };
        self.line(
            after,
            json!({"type": "assistant", "message": {
                "id": id, "model": "a-model", "stop_reason": stop, "content": [content]
            }}),
        );
    }

    fn call_told(mut self, tool: &str, input: &Value, said: &str, failed: bool) -> Session {
        let id = format!("call-{}", self.lines.len());
        self.reply(
            20,
            &json!({"type": "tool_use", "id": id, "name": tool, "input": input}),
        );
        self.line(
            10,
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": said}
            ]}}),
        );
        self
    }

    fn call(self, tool: &str, input: &Value) -> Session {
        self.call_told(tool, input, "out", false)
    }

    fn shell(self, command: &str) -> Session {
        self.call("Bash", &json!({ "command": command }))
    }

    fn reads(self, path: &str) -> Session {
        self.call("Read", &json!({ "file_path": path }))
    }

    fn edits(self) -> Session {
        self.call("Edit", &json!({"file_path": "/w/a.rs"}))
    }

    fn times(self, times: usize, step: impl Fn(Session) -> Session) -> Session {
        (0..times).fold(self, |session, _| step(session))
    }
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let mut init = Command::new("git");
        init.args(["init", "-q"]).current_dir(world.dir.path());
        assert!(init.status().unwrap().success());
        std::fs::create_dir_all(world.kept_in("-w").join("memory")).unwrap();
        std::fs::write(world.kept_in("-w").join("memory/a.md"), "a note").unwrap();
        for n in 1..=EARLIER_SESSIONS {
            world.opened("2026-01-01", &earlier(n), Session::new());
        }
        world.has_chats();
        world
    }

    fn kept_in(&self, project: &str) -> PathBuf {
        self.dir.path().join(".claude/projects").join(project)
    }

    fn has_chats(&self) {
        let store = self.dir.path().join(".t3/userdata/statev2.sqlite");
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        let chats = [(CHAT, earlier(1)), (OWN_CHAT, OWN.to_owned())];
        let store = Connection::open(store).unwrap();
        store
            .execute_batch("CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY, thread_id TEXT, owner_node_id TEXT, provider TEXT NOT NULL, last_run_ordinal INTEGER, updated_at TEXT NOT NULL, payload_json TEXT NOT NULL)")
            .unwrap();
        for (chat, session) in chats {
            store
                .execute(
                    "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?1, ?1, NULL, 'claudeAgent', 1, '2026-01-01', ?2)",
                    [chat, &json!({"nativeThreadRef": {"nativeId": session}}).to_string()],
                )
                .unwrap();
        }
    }

    fn opened(&self, day: &str, id: &str, mut session: Session) {
        session.reply(20, &json!({"type": "text", "text": "Done."}));
        let text: String = session
            .lines
            .into_iter()
            .map(|mut line| {
                let time = line["timestamp"].as_str().unwrap().to_owned();
                line["timestamp"] = json!(format!("{day}{time}"));
                format!("{line}\n")
            })
            .collect();
        std::fs::write(self.kept_in("-w").join(format!("{id}.jsonl")), text).unwrap();
    }

    fn picked_up(&self, more: &[&str]) -> String {
        let transcripts = self.kept_in("-w").display().to_string();
        let output = command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.dir.path())
            .args(["facts", "picked-up", "--since", "36500d"])
            .args(["--transcripts", &transcripts])
            .args(more)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOME", self.dir.path())
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("T3CODE_HOME")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn this_week(&self) -> Value {
        let shown: Value = serde_json::from_str(&self.picked_up(&["--json"])).unwrap();
        let weeks = shown["weeks"].as_array().unwrap();
        let this = weeks.iter().find(|week| week["from"] == THIS_WEEK);
        this.unwrap_or_else(|| panic!("no {THIS_WEEK} in {shown}"))
            .clone()
    }

    fn week_of(&self, session: Session) -> Value {
        self.opened("2026-01-07", OWN, session);
        self.this_week()
    }
}

fn ways(counted: &Value) -> Vec<String> {
    let by_way = counted["by_way"].as_object().unwrap();
    by_way
        .iter()
        .filter(|(_, sessions)| **sessions == json!(1))
        .map(|(way, _)| way.clone())
        .collect()
}

fn transcript(n: usize) -> String {
    format!("~/.claude/projects/-w/{}.jsonl", earlier(n))
}

fn searches_for_one_transcript_by_name(id: &str) -> Vec<String> {
    let all = "~/.claude/projects";
    vec![
        format!("f=$(find {all} -name '{id}.jsonl' | head -1); jq . \"$f\""),
        format!("f=$(find {all} -name '{id}*' | head -1); jq . \"$f\""),
        format!("find {all} -name '{id}.jsonl' | xargs jq ."),
        format!("find {all} -name '{id}.jsonl' -exec grep x {{}} +"),
        format!("find {all} -path '*/-w/*' -name '{id}.jsonl' | xargs jq ."),
        format!("id={id}; find {all} -name \"$id.jsonl\" | xargs jq ."),
        format!("for id in {id}; do find {all} -name \"$id.jsonl\" | xargs jq .; done"),
        format!("find {all} -name '*.jsonl' | grep {id} | xargs jq ."),
        format!("ls {all}/*/*.jsonl | grep {id} | head -1 | xargs jq ."),
        format!("fd {id} {all} | xargs jq ."),
        format!("grep -rh x --include='{id}.jsonl' {all}"),
        format!("grep -rh x --include '{id}.jsonl' {all}/-w"),
        format!("rg -g '{id}.jsonl' x {all}"),
        format!("rg --glob='**/{id}*' x {all}"),
    ]
}

fn searched_by_tool(glob: &str) -> Session {
    Session::new().call(
        "Grep",
        &json!({"pattern": "x", "path": "/h/.claude/projects", "glob": glob}),
    )
}

fn agent_said(report: &str) -> Session {
    Session::new().call_told(
        "Agent",
        &json!({"prompt": "find the session that did it"}),
        &format!("{report}\nagentId: a1b2c3d4e5f6a7b8c (use SendMessage to continue)\n<usage>tool_uses: 3</usage>"),
        false,
    )
}

fn is_counted_by(world: &World, session: Session, way: &str, about: &str) {
    let counted = world.week_of(session.edits());
    assert_eq!(ways(&counted[EDITED]), [way], "{about}");
    assert_eq!(counted[EDITED]["picked_up"], 1, "{about}");
}

#[test]
fn a_transcript_read_with_any_program_is_the_raw_way() {
    let world = World::new();
    let one = transcript(1);
    let id = earlier(1);
    for command in [
        format!("jq -r .message {one} | head"),
        format!("jq . ~/.claude/projects/-w/$CLAUDE_CODE_SESSION_ID.jsonl {one}"),
        format!(
            "CLAUDE_CODE_SESSION_ID={id}; jq . ~/.claude/projects/-w/$CLAUDE_CODE_SESSION_ID.jsonl"
        ),
        format!("grep -n greeting {one}"),
        format!("cd ~/.claude/projects/-w && tail -n 5 {id}.jsonl"),
        format!("P=~/.claude/projects/-w; jq . $P/{id}.jsonl"),
        format!("f=$(ls ~/.claude/projects/*/{id}.jsonl | head -1); jq . \"$f\""),
        format!("for f in {one}; do jq . \"$f\"; done"),
        format!("python3 -c \"print(open('/h/.claude/projects/-w/{id}.jsonl').read())\""),
        format!("python3 - {one} <<'E'\nimport sys\nprint(open(sys.argv[1]).read())\nE"),
        format!(
            "python3 - {id} <<'E'\nimport glob, sys\nglob.glob(f'{{home}}/.claude/projects/*/{{sys.argv[1]}}.jsonl')\nE"
        ),
        format!(
            "cat > /tmp/x.py <<'E'\nopen('/h/.claude/projects/-w/{id}.jsonl')\nE\npython3 /tmp/x.py"
        ),
        format!("ssh another-machine 'jq . {one}'"),
        format!("jq . ~/.codex/sessions/2026/01/01/rollout-2026-01-01T00-00-00-{id}.jsonl"),
        String::from("cat $(ls -t ~/.claude/projects/-w/*.jsonl | head -3)"),
        String::from(
            "f=$(ls ~/.claude/projects/-w/*.jsonl | head -1); python3 -c \"print(open('$f').read())\"",
        ),
        format!("jq --arg day \"$(date)\" . {one}"),
        String::from(
            "for n in 1 2 3; do jq . ~/.claude/projects/-w/0b1b2c3d-0000-4000-8000-00000000000$n.jsonl; done",
        ),
        String::from("while read -r id; do jq . ~/.claude/projects/-w/$id.jsonl; done < ids"),
    ] {
        is_counted_by(
            &world,
            Session::new().shell(&command),
            "raw_transcript",
            &command,
        );
    }
    for named in [id.clone(), UNKNOWN.to_owned()] {
        for command in searches_for_one_transcript_by_name(&named) {
            let search = Session::new().shell(&command);
            is_counted_by(&world, search, "raw_transcript", &command);
        }
        let glob = format!("{named}.jsonl");
        is_counted_by(&world, searched_by_tool(&glob), "raw_transcript", &glob);
    }
    let by_tool = Session::new().reads(&one.replace('~', "/h"));
    is_counted_by(&world, by_tool, "raw_transcript", "the Read tool");
    let script = format!("open('/h/.claude/projects/-w/{id}.jsonl')");
    let by_script = Session::new()
        .call(
            "Write",
            &json!({"file_path": "/tmp/look.py", "content": script}),
        )
        .shell("python3 /tmp/look.py");
    is_counted_by(&world, by_script, "raw_transcript", "a script it wrote");
}

#[test]
fn a_chat_a_recap_sessions_show_and_a_handover_note_are_ways_of_their_own() {
    let world = World::new();
    let id = earlier(1);
    let chat = Session::new().call(
        "mcp__t3-code__t3_thread_read",
        &json!({"threadId": CHAT, "view": "messages"}),
    );
    is_counted_by(&world, chat, "chat_in_the_app", "a chat");
    for command in [
        format!("target/release/wfactory sessions show {id} --json | jq ."),
        format!("cargo run -q -p wfactory -- sessions show {id}"),
    ] {
        let shown = Session::new().shell(&command);
        is_counted_by(&world, shown, "sessions_show", &command);
    }
    let recap = Session::new().reads(&format!("/w/.wf/recaps/claude-code.{id}.json"));
    is_counted_by(&world, recap, "recap_file", "a recap");
    for command in [
        "cat docs/HANDOVER.md",
        "find docs -name HANDOVER.md | xargs cat",
        "grep -rn --include='*handover*.md' x docs",
    ] {
        let note = Session::new().shell(command);
        is_counted_by(&world, note, "handover_note", command);
    }
    let written = json!({"file_path": "/tmp/handover.md", "content": "x"});
    let not_written = "File has not been read yet. Read it first before writing to it.";
    let after_a_write_that_failed = Session::new()
        .call_told("Write", &written, not_written, true)
        .reads("/tmp/handover.md");
    let about = "a note it failed to write over";
    is_counted_by(&world, after_a_write_that_failed, "handover_note", about);
    let beside_its_own = Session::new()
        .call("Write", &written)
        .shell("cat /tmp/handover.md docs/HANDOVER.md");
    is_counted_by(&world, beside_its_own, "handover_note", "beside its own");
}

#[test]
fn an_earlier_session_named_in_the_report_of_a_subagent_still_counts() {
    let world = World::new();
    let id = earlier(1);
    let told = || agent_said(&format!("It was {id}, in the chat {CHAT}."));
    is_counted_by(
        &world,
        told().reads(&transcript(1)),
        "raw_transcript",
        "raw",
    );
    let shown = told().shell(&format!("wfactory sessions show {id}"));
    is_counted_by(&world, shown, "sessions_show", "shown");
    let recap = told().reads(&format!("/w/.wf/recaps/claude-code.{id}.json"));
    is_counted_by(&world, recap, "recap_file", "a recap");
    let read_chat =
        |session: Session| session.call("mcp__t3-code__t3_thread_read", &json!({"threadId": CHAT}));
    is_counted_by(&world, read_chat(told()), "chat_in_the_app", "a chat");
    let delegated = Session::new().call_told(
        "mcp__t3-code__delegate_task",
        &json!({"task": "find the chat that did it"}),
        &json!({"childThreadId": LAUNCHED_CHAT, "summary": format!("It was {CHAT}")}).to_string(),
        false,
    );
    is_counted_by(&world, read_chat(delegated), "chat_in_the_app", "delegated");
}

#[test]
fn what_is_no_other_sessions_does_not_count() {
    let world = World::new();
    let one = transcript(1);
    let own = format!("~/.claude/projects/-w/{OWN}");
    for command in [
        String::from("cat ~/.claude/projects/-w/memory/a.md"),
        String::from("cat ~/.claude/projects/-w/memory/*.md"),
        String::from("grep -rn greeting ~/.claude/projects/-w/memory"),
        String::from("grep -rn --include=*.md greeting ~/.claude/projects/-w"),
        String::from("ls -t ~/.claude/projects/-w/*.jsonl | head"),
        format!("jq . {own}.jsonl"),
        String::from("jq . ~/.claude/projects/-w/$CLAUDE_CODE_SESSION_ID.jsonl"),
        String::from("jq . ~/.claude/projects/-w/${CLAUDE_CODE_SESSION_ID}.jsonl"),
        String::from(
            r#"find ~/.claude/projects -name "$CLAUDE_CODE_SESSION_ID.jsonl" | xargs jq ."#,
        ),
        String::from(
            r#"find ~/.claude/projects -name "${CLAUDE_CODE_SESSION_ID}.jsonl" | xargs jq ."#,
        ),
        format!("cat {own}/subagents/agent-a1.jsonl"),
        format!("cat {own}/tool-results/b.txt"),
        String::from("f=$(ls -t ~/.claude/projects/-w/*.jsonl | head -1); jq . \"$f\""),
        format!("wfactory sessions show {OWN}"),
        String::from("wfactory sessions show --help"),
        format!("echo {one}"),
        format!("git commit -m 'read {one}'"),
        String::from("grep -rn HANDOVER.md docs"),
        String::from("cat crates/harness/tests/hand_over.rs"),
        String::from("find ~/.claude/projects -name '*.md' | xargs cat"),
        String::from("find ~/.claude/projects -name memory | xargs ls | xargs cat"),
        String::from("sed -i s/a/b/ docs/HANDOVER.md"),
        String::from("sed -i s/a/b/ \"$SOMEWHERE/HANDOVER.md\""),
        String::from("python3 - <<'E'\nopen('docs/HANDOVER.md','w').write('x')\nE"),
        String::from(
            "python3 - <<'E'\np = 'docs/HANDOVER.md'\ns = open(p).read()\nopen(p, 'w').write(s)\nE",
        ),
        String::from("cat > /tmp/handover.md <<'E'\nx\nE\ncat /tmp/handover.md"),
    ]
    .into_iter()
    .chain(searches_for_one_transcript_by_name(OWN))
    {
        let counted = world.week_of(Session::new().shell(&command).edits());
        assert_eq!(counted[EDITED]["picked_up"], 0, "{command}");
        assert_eq!(counted[EDITED]["sessions"], 1, "{command}");
    }
    let read_chat = |session: Session, chat: &str| {
        session.call("mcp__t3-code__t3_thread_read", &json!({ "threadId": chat }))
    };
    let launched = Session::new().call_told(
        "mcp__t3-code__t3_thread_launch",
        &json!({"message": "go"}),
        &json!({ "threadId": LAUNCHED_CHAT }).to_string(),
        false,
    );
    let delegated = Session::new().call_told(
        "mcp__t3-code__delegate_task",
        &json!({"task": "go"}),
        &json!({ "childThreadId": LAUNCHED_CHAT }).to_string(),
        false,
    );
    let wrote_a_note = || {
        Session::new().call(
            "Write",
            &json!({"file_path": "/tmp/handover.md", "content": "x"}),
        )
    };
    let refused = "The user doesn't want to proceed with this tool use.";
    for (about, session) in [
        ("its own chat", read_chat(Session::new(), OWN_CHAT)),
        ("a chat it started", read_chat(launched, LAUNCHED_CHAT)),
        ("a task it gave", read_chat(delegated, LAUNCHED_CHAT)),
        (
            "its own transcript by a search",
            searched_by_tool(&format!("{OWN}.jsonl")),
        ),
        ("a search of other files", searched_by_tool("*.md")),
        (
            "a note it wrote, read",
            wrote_a_note().reads("/tmp/handover.md"),
        ),
        (
            "a note it wrote, shown",
            wrote_a_note().shell("cd /tmp && cat ./handover.md"),
        ),
        (
            "a note it wrote, found",
            wrote_a_note().shell("find /tmp -name '*handover.md' | xargs cat"),
        ),
        (
            "a note it wrote from the shell",
            Session::new()
                .shell("S=/tmp/s; cat > $S/handover.md <<'E'\nx\nE")
                .shell("cat /tmp/s/handover.md"),
        ),
        (
            "a refused call",
            Session::new().call_told(
                "Bash",
                &json!({"command": format!("jq . {one}")}),
                refused,
                true,
            ),
        ),
        (
            "a read after the first edit",
            Session::new().edits().reads(&one),
        ),
    ] {
        let counted = world.week_of(session.edits());
        assert_eq!(counted[EDITED]["picked_up"], 0, "{about}");
    }
}

#[test]
fn more_than_ten_different_transcripts_are_a_task_of_its_own() {
    let world = World::new();
    let reads = |most: usize| (1..=most).fold(Session::new(), |s, n| s.reads(&transcript(n)));
    let shown = |session: Session| {
        let counted = &world.week_of(session.edits())[EDITED];
        (
            counted["picked_up"].clone(),
            counted["read_transcripts_as_the_task"].clone(),
        )
    };
    let (picks_up, is_the_task) = ((json!(1), json!(0)), (json!(0), json!(1)));
    assert_eq!(shown(reads(10)), picks_up);
    assert_eq!(shown(reads(11)), is_the_task);
    let again = Session::new().times(12, |session| session.reads(&transcript(1)));
    assert_eq!(shown(again), picks_up, "one transcript read twelve times");
    for command in [
        "python3 - <<'E'\nimport glob, os\nglob.glob(os.path.expanduser('~/.claude/projects/*/*.jsonl'))\nE",
        "grep -l greeting ~/.claude/projects/-w/*.jsonl",
        "find ~/.claude/projects -name '*.jsonl' | xargs grep -l greeting",
        "for f in ~/.claude/projects/-w/*.jsonl; do jq . \"$f\"; done",
        "rg greeting ~/.claude/projects",
        "find ~/.claude/projects -name '*.jsonl' | xargs grep -l 0a1b2c3d-0000-4000-8000-0000000000ff",
        "rg -g '*.jsonl' greeting ~/.claude/projects",
        "cd ~/.claude/projects; grep -rh greeting --include=*.jsonl .",
    ] {
        assert_eq!(
            shown(Session::new().shell(command)),
            is_the_task,
            "{command}"
        );
    }
}

#[test]
fn a_pattern_counts_only_the_transcripts_begun_by_then() {
    let world = World::new();
    for n in 1..=EARLIER_SESSIONS {
        world.opened("2026-01-20", &earlier(n), Session::new());
    }
    world.opened("2026-01-01", &earlier(1), Session::new());
    let search = Session::new().shell("grep -l greeting ~/.claude/projects/-w/*.jsonl");
    let counted = &world.week_of(search.edits())[EDITED];
    assert_eq!(counted["picked_up"], 1, "{counted}");
}

#[test]
fn a_session_without_an_edit_is_judged_over_its_first_thirty_calls_and_shown_apart() {
    let world = World::new();
    let look = |session: Session| session.shell("ls");
    let after = |calls: usize| Session::new().times(calls, look).reads(&transcript(1));
    let counted = world.week_of(after(29));
    assert_eq!(counted[UNEDITED]["picked_up"], 1);
    assert_eq!(counted[EDITED]["sessions"], 0);
    let late = world.week_of(after(30));
    assert_eq!(
        (&late[UNEDITED]["sessions"], &late[UNEDITED]["picked_up"]),
        (&json!(1), &json!(0))
    );
    let edited_later = world.week_of(after(30).edits());
    assert_eq!(edited_later[EDITED]["picked_up"], 1);
    assert_eq!(edited_later[UNEDITED]["sessions"], 0);
}

#[test]
fn a_scratch_file_is_no_edit_and_a_file_of_the_work_is_one_also_from_the_shell() {
    let world = World::new();
    for (command, is_an_edit) in [
        ("S=/tmp/scratch; ls > $S/listing", false),
        ("S=/tmp/scratch; cat > $S/look.py <<'E'\nprint(1)\nE", false),
        ("python3 -c \"open('/tmp/a', 'w').write('b')\"", false),
        ("rm /tmp/a", false),
        ("ls > listing", true),
        ("ls > \"$SOMEWHERE/listing\"", true),
        ("sed -i s/a/b/ src/a.rs", true),
        ("rm src/a.rs", true),
    ] {
        let session = Session::new().shell(command).reads(&transcript(1)).edits();
        let counted = &world.week_of(session)[EDITED];
        assert_eq!(counted["picked_up"], u8::from(!is_an_edit), "{command}");
    }
}

#[test]
fn the_calls_and_the_time_until_the_next_reply_are_the_median_of_those_that_picked_up() {
    let world = World::new();
    let reading = |times: usize| {
        Session::new()
            .shell("ls")
            .times(times, |session| session.reads(&transcript(1)))
            .edits()
    };
    world.opened("2026-01-05", &earlier(21), reading(1));
    world.opened("2026-01-06", &earlier(22), reading(2));
    world.opened("2026-01-11", &earlier(23), reading(6));
    world.opened("2026-01-12", &earlier(24), reading(9));
    let counted = world.week_of(Session::new().edits())[EDITED].clone();
    assert_eq!(counted["sessions"], 4);
    assert_eq!(counted["picked_up"], 3);
    assert_eq!(counted["median_calls"], 2);
    assert_eq!(counted["median_seconds"], 60);
}

#[test]
fn a_first_message_with_the_link_or_id_of_another_session_points_at_it() {
    let world = World::new();
    let one = earlier(1);
    for (first, points) in [
        (format!("Go on from {one}, please"), 1),
        (format!("Go on from {}", transcript(1)), 1),
        (format!("See [the chat](t3-thread://host/{CHAT})"), 1),
        (format!("See [a chat](t3-thread://host/{UNKNOWN})"), 1),
        (format!("Why?\n\n```\nopened {one}\n```"), 0),
        (format!("What is the record {UNKNOWN}?"), 0),
        (format!("What did {OWN} do?"), 0),
        (format!("Rename [this](t3-thread://host/{OWN_CHAT})"), 0),
        (String::from("Go on from yesterday"), 0),
    ] {
        let mut session = Session::asked(&first);
        let later = json!({"type": "user", "message": {"content": format!("and {one}")}});
        session.line(5, later);
        assert_eq!(
            world.week_of(session)["first_messages"],
            json!({"typed": 1, "pointed_at_an_earlier_session": points}),
            "{first}"
        );
    }
}

#[test]
fn a_session_a_program_started_is_left_out() {
    let world = World::new();
    world.opened("2026-01-06", &earlier(21), Session::new());
    let mut session = Session::new();
    session.entrypoint = "sdk-cli";
    for line in &mut session.lines {
        line["entrypoint"] = json!("sdk-cli");
    }
    let counted = world.week_of(session.reads(&transcript(1)));
    assert_eq!(counted[UNEDITED]["sessions"], 1);
    assert_eq!(counted[UNEDITED]["picked_up"], 0);
}

#[test]
fn only_counts_are_printed() {
    let world = World::new();
    let first = format!("{PROMPT} as {} did", earlier(1));
    world.opened(
        "2026-01-07",
        OWN,
        Session::asked(&first).reads(&transcript(1)).edits(),
    );
    let home = Path::new(world.dir.path()).display().to_string();
    for shown in [world.picked_up(&[]), world.picked_up(&["--json"])] {
        assert!(shown.contains(THIS_WEEK), "{shown}");
        for private in [PROMPT, OWN, &earlier(1), "/w", "a.rs", &home] {
            assert!(!shown.contains(private), "{private:?} is in: {shown}");
        }
    }
    let words = world.picked_up(&[]);
    assert!(words.contains("HANDOVER NOTE"), "{words}");
}

#[test]
fn a_session_whose_calls_cannot_be_read_is_left_out_and_told_with_its_version() {
    let world = World::new();
    let counted = world.week_of(Session::new().reads(&transcript(1)).edits());
    assert_eq!(counted[EDITED]["picked_up"], 1);
    let mut renamed = Session::new().reads(&transcript(1)).edits();
    for line in &mut renamed.lines {
        line["version"] = json!("9.9.9");
        if line["type"] == "assistant" {
            line["message"]["actions"] = line["message"]["content"].take();
            line["message"]["content"] = json!([]);
        }
    }
    world.opened("2026-01-07", OWN, renamed);
    let shown: Value = serde_json::from_str(&world.picked_up(&["--json"])).unwrap();
    let mut weeks = shown["weeks"].as_array().unwrap().iter();
    assert!(weeks.all(|week| week["from"] != THIS_WEEK), "{shown}");
    assert_eq!(
        shown["left_out_as_not_understood"],
        json!({"sessions": 1, "versions": ["9.9.9"]})
    );
    let words = world.picked_up(&[]);
    assert!(words.contains("1 sessions are left out"), "{words}");
    assert!(words.contains("claude-code 9.9.9"), "{words}");
}
