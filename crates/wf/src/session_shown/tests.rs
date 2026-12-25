use std::cell::Cell;
use std::io::{self, BufReader, Read, Write};
use std::rc::Rc;

use lane::{ClaudeCode, Codex, Script, StepKind, Worker};
use secrets::Secrets;
use serde_json::{Value, json};
use tracker::UnitId;

use super::{Asked, Of, PastSession, Shown, chosen};

const WHOLE_CALLS: bool = true;
const JSON: bool = true;

fn printed(worker: &dyn Worker, output: &str, json: bool, whole_calls: bool) -> String {
    let mut to = Vec::new();
    let secrets = Secrets::of_env_files(["TOKEN=synthetic-value-9137\n"]);
    let mut shown = Shown {
        to: &mut to,
        secrets: &secrets,
        json,
        whole_calls,
    };
    let mut of = Of {
        shown: &mut shown,
        step: (3, 1, 2),
        after_a_call: None,
    };
    of.conversation(output.as_bytes(), worker).unwrap();
    String::from_utf8(to).unwrap()
}

fn lines(events: &[Value]) -> String {
    events.iter().map(|event| format!("{event}\n")).collect()
}

fn claude_says(content: Value) -> Value {
    json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [content]}})
}

fn claude_answers(id: &str, failed: bool, content: &str) -> Value {
    json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": content}
    ]}})
}

fn claudes() -> String {
    lines(&[
        json!({"type": "system", "subtype": "init", "session_id": "s"}),
        claude_says(json!({"type": "text", "text": "First I look.\n\nThe rest follows."})),
        claude_says(
            json!({"type": "tool_use", "id": "a", "name": "Read", "input": {"file_path": "src/a.rs", "limit": 5}}),
        ),
        claude_says(
            json!({"type": "tool_use", "id": "b", "name": "Bash", "input": {"command": "make \\\n  all"}}),
        ),
        claude_answers("b", true, "1\n2\n3\n4\n5\n6\n7"),
        claude_answers("a", false, "fn a() {}"),
        claude_says(json!({"type": "text", "text": "Then it works."})),
        json!({"type": "result", "subtype": "success", "result": "Then it works."}),
    ])
}

fn codexs() -> String {
    let item = |event: &str, item: Value| json!({"type": event, "item": item});
    lines(&[
        json!({"type": "thread.started", "thread_id": "t"}),
        item(
            "item.completed",
            json!({"id": "0", "type": "agent_message", "text": "First I look.\n\nThe rest follows."}),
        ),
        item(
            "item.completed",
            json!({"id": "1", "type": "mcp_tool_call", "server": "files", "tool": "read", "arguments": {"file_path": "src/a.rs", "limit": 5}, "status": "completed", "result": {"content": [{"type": "text", "text": "fn a() {}"}]}}),
        ),
        item(
            "item.started",
            json!({"id": "2", "type": "command_execution", "command": "make \\\n  all"}),
        ),
        item(
            "item.completed",
            json!({"id": "2", "type": "command_execution", "command": "make \\\n  all", "status": "failed", "aggregated_output": "1\n2\n3\n4\n5\n6\n7"}),
        ),
        item(
            "item.completed",
            json!({"id": "3", "type": "agent_message", "text": "Then it works."}),
        ),
        json!({"type": "turn.completed", "usage": {"output_tokens": 1}}),
    ])
}

fn conversation(read_tool: &str) -> String {
    format!(
        "First I look.

The rest follows.

> {read_tool}: file_path: src/a.rs, limit: 5
> Bash: make \\ all
< Bash failed:
  1
  2
  3
  4
  5
  …

Then it works.
"
    )
}

#[test]
fn both_providers_text_comes_out_whole_and_in_order_with_calls_on_a_line_and_no_json() {
    let claude = ClaudeCode::new("m");
    assert_eq!(
        printed(&claude, &claudes(), false, false),
        conversation("Read")
    );
    let codex = Codex::new("m");
    assert_eq!(
        printed(&codex, &codexs(), false, false),
        conversation("mcp__files__read")
    );
}

#[test]
fn whole_calls_have_all_of_their_input_and_of_every_answer() {
    let shown = printed(&ClaudeCode::new("m"), &claudes(), false, WHOLE_CALLS);
    for whole in [
        "> Read:\n  file_path: src/a.rs\n  limit: 5\n",
        "> Bash:\n  make \\\n    all\n",
        "< Bash failed:\n  1\n  2\n  3\n  4\n  5\n  6\n  7\n",
        "< Read answered:\n  fn a() {}\n",
    ] {
        assert!(shown.contains(whole), "{whole} is not in {shown}");
    }
}

#[test]
fn as_json_each_entry_is_one_object_that_names_its_step() {
    let shown = printed(&Codex::new("m"), &codexs(), JSON, false);
    let entries: Vec<Value> = shown
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let kinds: Vec<&str> = entries
        .iter()
        .map(|entry| entry["entry"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["said", "call", "call", "answer", "said"]);
    assert_eq!(
        entries[3],
        json!({"unit": 3, "attempt": 1, "step": 2, "entry": "answer", "by_subagent": false,
            "tool": "Bash", "failed": true, "text": "1\n2\n3\n4\n5\n…"})
    );
}

#[test]
fn a_line_still_being_written_is_left_out_wherever_it_is_cut() {
    let claude = ClaudeCode::new("m");
    let whole = lines(&[claude_says(json!({"type": "text", "text": "I look."}))]);
    let next = claude_says(json!({"type": "text", "text": "I fix ü."})).to_string();
    for written in 0..next.len() {
        let bytes = [whole.as_bytes(), &next.as_bytes()[..written]].concat();
        let text = String::from_utf8_lossy(&bytes);
        assert_eq!(
            printed(&claude, &text, false, false),
            "I look.\n",
            "{written}"
        );
    }
    assert_eq!(
        printed(&claude, "", false, false),
        "(nothing written yet)\n"
    );
}

#[test]
fn an_output_cut_down_to_its_end_says_so_and_shows_the_whole_lines_left() {
    let note = "wf took 900 bytes out of the start of this output at 2026-12-01T10:00:00Z, and its last 4000 bytes follow";
    let left = lines(&[claude_says(json!({"type": "text", "text": "Done."}))]);
    let output = format!("{note}\nxt\":\"cut\"}}]}}}}\n{left}");
    assert_eq!(
        printed(&ClaudeCode::new("m"), &output, false, false),
        format!("({note})\n\nDone.\n")
    );
}

#[test]
fn an_output_that_cannot_be_read_as_a_conversation_says_so() {
    let script = Script { command: vec![] };
    assert_eq!(
        printed(&script, &claudes(), false, false),
        format!("({})\n", lane::CANNOT_READ_ITS_SESSIONS)
    );
    let shown = printed(&ClaudeCode::new("m"), "error: no such flag\n", false, false);
    assert!(shown.starts_with("(no line of the output"), "{shown}");
}

#[test]
fn what_a_terminal_would_act_on_and_known_secrets_are_not_printed() {
    let output = lines(&[
        claude_says(json!({"type": "text", "text": "\u{1b}[2Jred\r\n\tand synthetic-value-9137"})),
        claude_says(
            json!({"type": "tool_use", "id": "a", "name": "Bash", "input": {"command": "echo synthetic-value-9137"}}),
        ),
        claude_answers("a", true, "synthetic-value-9137"),
    ]);
    let shown = printed(&ClaudeCode::new("m"), &output, false, false);
    assert!(
        shown.starts_with("[2Jred\n\tand (hidden)\n\n> Bash: echo (hidden)\n"),
        "{shown}"
    );
    assert!(!shown.contains("9137"), "{shown}");
}

struct Written {
    turn: Vec<u8>,
    turns_left: usize,
    at: usize,
    read: Rc<Cell<u64>>,
}

impl Read for Written {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.turns_left == 0 {
            return Ok(0);
        }
        let given = (&self.turn[self.at..]).read(into)?;
        self.at += given;
        if self.at == self.turn.len() {
            self.at = 0;
            self.turns_left -= 1;
        }
        self.read.set(self.read.get() + given as u64);
        Ok(given)
    }
}

struct Printed {
    read: Rc<Cell<u64>>,
    read_at_last_write: u64,
    most_between_writes: u64,
    written: Vec<u8>,
}

impl Write for Printed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let read = self.read.get();
        let since = read - self.read_at_last_write;
        self.most_between_writes = self.most_between_writes.max(since);
        self.read_at_last_write = read;
        self.written.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn an_output_of_50_mb_is_printed_as_it_is_read_and_never_held_whole() {
    const TURNS: usize = 51;
    let turn = lines(&[
        claude_says(json!({"type": "text", "text": "I read it."})),
        claude_answers("a", false, &"x".repeat(1 << 20)),
    ]);
    let one_turn = turn.len() as u64;
    let read = Rc::new(Cell::new(0));
    let output = Written {
        turn: turn.into_bytes(),
        turns_left: TURNS,
        at: 0,
        read: Rc::clone(&read),
    };
    let mut to = Printed {
        read: Rc::clone(&read),
        read_at_last_write: 0,
        most_between_writes: 0,
        written: Vec::new(),
    };
    let mut shown = Shown {
        to: &mut to,
        secrets: &Secrets::default(),
        json: false,
        whole_calls: false,
    };
    let mut of = Of {
        shown: &mut shown,
        step: (3, 1, 2),
        after_a_call: None,
    };
    of.conversation(BufReader::new(output), &ClaudeCode::new("m"))
        .unwrap();
    assert!(read.get() > 50 << 20, "{} bytes", read.get());
    let written = String::from_utf8(to.written).unwrap();
    assert_eq!(written.matches("I read it.").count(), TURNS);
    assert!(
        to.most_between_writes < 2 * one_turn,
        "{} bytes were read before what was in them was printed, with turns of {one_turn}",
        to.most_between_writes
    );
}

#[test]
fn a_call_with_no_input_is_named_alone_and_line_ends_after_a_text_are_left_out() {
    let output = lines(&[
        claude_says(json!({"type": "text", "text": "I ask.\n\n"})),
        claude_says(json!({"type": "tool_use", "id": "a", "name": "List", "input": {}})),
    ]);
    assert_eq!(
        printed(&ClaudeCode::new("m"), &output, false, false),
        "I ask.\n\n> List\n"
    );
}

fn ran(attempt: u32, step: u32, kind: StepKind) -> PastSession {
    PastSession {
        unit: UnitId(3),
        attempt,
        step,
        kind,
        worker: lane::WorkerChoice::default(),
        provider: String::from("claude"),
        by_the_owners_session: false,
        prompt: "prompt".into(),
        output: None,
        submitted: None,
        recorded: None,
        runs_at: None,
    }
}

#[test]
fn the_last_session_is_chosen_unless_an_attempt_a_step_or_all_are_asked_for() {
    let of = |asked: Asked| {
        let ran = vec![
            ran(1, 2, StepKind::Session),
            ran(1, 5, StepKind::Review),
            ran(1, 6, StepKind::Session),
            ran(2, 2, StepKind::Session),
            ran(2, 4, StepKind::Review),
        ];
        chosen(UnitId(3), ran, asked)
            .map(|found| {
                found
                    .iter()
                    .map(|ran| (ran.attempt, ran.step))
                    .collect::<Vec<_>>()
            })
            .map_err(|refused| refused.to_string())
    };
    let asked = |attempt: Option<u32>, step: Option<u32>, all: bool| Asked { attempt, step, all };
    assert_eq!(of(asked(None, None, false)), Ok(vec![(2, 2)]));
    assert_eq!(of(asked(Some(1), None, false)), Ok(vec![(1, 6)]));
    assert_eq!(of(asked(None, Some(4), false)), Ok(vec![(2, 4)]));
    assert_eq!(of(asked(Some(1), Some(5), false)), Ok(vec![(1, 5)]));
    assert_eq!(
        of(asked(Some(1), None, true)),
        Ok(vec![(1, 2), (1, 5), (1, 6)])
    );
    assert_eq!(of(asked(None, None, true)).unwrap().len(), 5);
    let refused = of(asked(None, Some(5), false)).unwrap_err();
    assert!(
        refused.contains("--attempt 1 --step 5 (review)"),
        "{refused}"
    );
    let none = chosen(UnitId(3), Vec::new(), Asked::default()).unwrap_err();
    assert!(none.to_string().contains("no session yet"), "{none}");
}
