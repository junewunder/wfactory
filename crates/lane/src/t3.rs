use std::fmt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};

use crate::claude::{BASH_COMMAND_CHARS, TOOL_INPUT_CHARS};
use crate::owner_calls::CallsWanted;
use crate::session::ToolCall;

pub const T3_HOME_VAR: &str = "T3CODE_HOME";
pub const T3_DEFAULT_HOME: &str = ".t3";
pub const T3_STORE: &str = "userdata/statev2.sqlite";
pub const T3_ITEMS_TABLE: &str = "orchestration_v2_projection_turn_items";
pub const T3_ITEMS_NOT_CALLS: [&str; 14] = [
    "user_message",
    "assistant_message",
    "reasoning",
    "checkpoint",
    "compaction",
    "notification",
    "error",
    "system_notice",
    "approval_request",
    "user_input_request",
    "secret_request",
    "link_request",
    "run_interrupt_request",
    "run_interrupt_result",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Copied {
    pub calls: Vec<ToolCall>,
    pub not_understood: Vec<String>,
}

enum Item {
    Call(ToolCall),
    NotACall,
    NotUnderstood(String),
}

pub fn t3_home(vars: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let set = |name: &str| vars(name).filter(|value| !value.trim().is_empty());
    set(T3_HOME_VAR)
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|home| Path::new(&home).join(T3_DEFAULT_HOME)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotCopied {
    NoHome,
    NoStore(PathBuf),
    Unreadable {
        store: PathBuf,
        why: String,
    },
    NoCalls {
        store: PathBuf,
        not_understood: Vec<String>,
    },
}

impl fmt::Display for NotCopied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotCopied::NoHome => write!(
                f,
                "neither {T3_HOME_VAR} nor HOME is set, so T3 Code's store cannot be found"
            ),
            NotCopied::NoStore(store) => write!(
                f,
                "T3 Code's store {} is not there: T3 Code may keep it elsewhere now",
                store.display()
            ),
            NotCopied::Unreadable { store, why } => write!(
                f,
                "T3 Code's store {} could not be read as {T3_ITEMS_TABLE}, so its format may have changed: {why}",
                store.display()
            ),
            NotCopied::NoCalls {
                store,
                not_understood,
            } if not_understood.is_empty() => write!(
                f,
                "T3 Code's store {} has no calls for the thread while the session ran, though it made at least its submit: the format may have changed",
                store.display()
            ),
            NotCopied::NoCalls {
                store,
                not_understood,
            } => write!(
                f,
                "T3 Code's store {} has no call wf can read for the thread while the session ran, so its format may have changed: {}",
                store.display(),
                not_understood.join(", ")
            ),
        }
    }
}

pub fn thread_calls(
    home: Option<&Path>,
    thread: &str,
    from: Timestamp,
    to: Timestamp,
) -> Result<Copied, NotCopied> {
    let (store, copied) = calls_in_thread(home, thread, &CallsWanted::between(from, to))?;
    if copied.calls.is_empty() {
        return Err(NotCopied::NoCalls {
            store,
            not_understood: copied.not_understood,
        });
    }
    Ok(copied)
}

pub(crate) fn calls_in_thread(
    home: Option<&Path>,
    thread: &str,
    wanted: &CallsWanted,
) -> Result<(PathBuf, Copied), NotCopied> {
    let store = home.ok_or(NotCopied::NoHome)?.join(T3_STORE);
    if !store.is_file() {
        return Err(NotCopied::NoStore(store));
    }
    let unreadable = |why: String| NotCopied::Unreadable {
        store: store.clone(),
        why,
    };
    let items =
        read_items(&store, thread, wanted.from).map_err(|error| unreadable(error.to_string()))?;
    let mut copied = Copied::default();
    for payload in &items {
        let Ok(item) = serde_json::from_str::<Value>(payload) else {
            copied
                .not_understood
                .push(String::from("an item that is not JSON"));
            continue;
        };
        let started = item["startedAt"]
            .as_str()
            .and_then(|started| started.parse::<Timestamp>().ok());
        match (started, item_of(&item)) {
            (_, Item::NotACall) => {}
            (Some(started), Item::Call(call)) if wanted.include(started) => {
                copied.calls.push(call);
            }
            (Some(_), Item::Call(_)) => {}
            (None, _) => copied.not_understood.push(format!(
                "a {} item with no startedAt",
                item["type"].as_str().unwrap_or("typeless")
            )),
            (Some(started), Item::NotUnderstood(what)) if wanted.include(started) => {
                copied.not_understood.push(what);
            }
            (Some(_), Item::NotUnderstood(_)) => {}
        }
    }
    Ok((store, copied))
}

const MARGIN_FOR_ITS_TIME_FORMAT: jiff::SignedDuration = jiff::SignedDuration::from_secs(60);

fn read_items(store: &Path, thread: &str, from: Timestamp) -> rusqlite::Result<Vec<String>> {
    let mut conn = Connection::open_with_flags(
        store,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_handler(Some(os::retry_while_busy))?;
    let updated_since = (from - MARGIN_FOR_ITS_TIME_FORMAT)
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string();
    let mut statement = conn.prepare(&format!(
        "SELECT payload_json FROM {T3_ITEMS_TABLE} WHERE thread_id = ?1 AND updated_at >= ?2 ORDER BY ordinal"
    ))?;
    statement
        .query_map(params![thread, updated_since], |row| {
            row.get::<_, String>(0)
        })?
        .collect()
}

fn cut(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect()
}

fn as_input(value: &Value) -> String {
    cut(&value.to_string(), TOOL_INPUT_CHARS)
}

fn item_of(item: &Value) -> Item {
    let Some(kind) = item["type"].as_str() else {
        return Item::NotUnderstood(String::from("an item with no type"));
    };
    if item["nativeItemRef"].is_null() || T3_ITEMS_NOT_CALLS.contains(&kind) {
        return Item::NotACall;
    }
    match call_of(kind, item) {
        Some(call) => Item::Call(call),
        None => Item::NotUnderstood(format!("a {kind} item")),
    }
}

fn call_of(kind: &str, item: &Value) -> Option<ToolCall> {
    let (name, input) = match kind {
        "command_execution" => (
            String::from("Bash"),
            match &item["input"] {
                Value::String(command) => cut(command, BASH_COMMAND_CHARS),
                other => cut(&other.to_string(), BASH_COMMAND_CHARS),
            },
        ),
        "file_change" => (
            String::from("Edit"),
            as_input(&json!({"file_path": item["fileName"].as_str()?})),
        ),
        "dynamic_tool" => (
            item["toolName"].as_str()?.to_owned(),
            as_input(&item["input"]),
        ),
        "web_search" => (
            String::from("WebSearch"),
            as_input(&json!({"patterns": item["patterns"]})),
        ),
        "subagent" => (
            String::from("Agent"),
            as_input(&json!({"description": item["title"], "prompt": item["prompt"]})),
        ),
        _ => return None,
    };
    Some(ToolCall {
        name,
        input,
        ..ToolCall::default()
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::Timestamp;
    use rusqlite::Connection;

    use super::{NotCopied, T3_STORE, thread_calls};
    use crate::session::ToolCall;

    const ITEM_KINDS: &str = include_str!("t3_item_kinds.jsonl");
    const RECORDED: &str = include_str!("t3_recorded.jsonl");
    const RECORDED_THREAD: &str = "mcp:7a11f063-fd52-4237-8bf0-630c7ee0f8a9";
    const THREAD: &str = "mcp:00000000-0000-4000-8000-000000000001";

    fn store_with(home: &Path, payloads: &[&str]) {
        let store = home.join(T3_STORE);
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        let conn = Connection::open(store).unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_turn_items (turn_item_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, ordinal INTEGER NOT NULL, type TEXT NOT NULL, updated_at TEXT NOT NULL, payload_json TEXT NOT NULL)",
        )
        .unwrap();
        for payload in payloads {
            let item: serde_json::Value = serde_json::from_str(payload).unwrap();
            conn.execute(
                "INSERT INTO orchestration_v2_projection_turn_items VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    item["id"].as_str().unwrap(),
                    item["threadId"].as_str().unwrap(),
                    item["ordinal"].as_i64().unwrap(),
                    item["type"].as_str().unwrap(),
                    item["updatedAt"].as_str().unwrap(),
                    payload
                ],
            )
            .unwrap();
        }
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn call(name: &str, input: &str) -> ToolCall {
        ToolCall {
            name: name.to_owned(),
            input: input.to_owned(),
            ..ToolCall::default()
        }
    }

    #[test]
    fn a_recorded_threads_calls_read_as_a_lanes_between_the_two_times() {
        let home = tempfile::tempdir().unwrap();
        store_with(home.path(), &ITEM_KINDS.lines().collect::<Vec<_>>());
        let copied = thread_calls(
            Some(home.path()),
            THREAD,
            at("2026-12-11T04:00:10Z"),
            at("2026-12-11T04:05:00Z"),
        )
        .unwrap();
        assert!(copied.not_understood.is_empty(), "{copied:?}");
        assert_eq!(
            copied.calls,
            [
                call("Read", r#"{"file_path":"/work/notes.txt"}"#),
                call("Bash", "grep -n done notes.txt"),
                call("Edit", r#"{"file_path":"/work/notes.txt"}"#),
                call("Bash", "git commit -qam notes"),
                call("WebSearch", r#"{"patterns":["https://example.com/notes"]}"#),
                call(
                    "Agent",
                    r#"{"description":"Check the notes","prompt":"Read notes.txt and say whether it says done."}"#
                ),
                call(
                    "mcp__wf__submit",
                    r#"{"outcome":"done","report":"wrote done"}"#
                ),
            ]
        );
    }

    #[test]
    fn a_recorded_thread_gives_the_calls_after_take_up_to_submit_and_never_t3s_own_items() {
        let home = tempfile::tempdir().unwrap();
        store_with(home.path(), &RECORDED.lines().collect::<Vec<_>>());
        let copied = thread_calls(
            Some(home.path()),
            RECORDED_THREAD,
            at("2026-12-11T04:57:55.200Z"),
            at("2026-12-11T04:58:02Z"),
        )
        .unwrap();
        assert!(copied.not_understood.is_empty(), "{copied:?}");
        let calls = copied.calls;
        let names: Vec<&str> = calls.iter().map(|call| call.name.as_str()).collect();
        assert_eq!(
            names,
            ["Bash", "Bash", "mcp__wf__run_check", "mcp__wf__submit"]
        );
        assert_eq!(
            calls[0].input,
            "pwd; git status --short; git branch --show-current; cat notes.txt"
        );
        let whole = thread_calls(
            Some(home.path()),
            RECORDED_THREAD,
            at("2026-12-11T04:57:00Z"),
            at("2026-12-11T04:59:00Z"),
        )
        .unwrap()
        .calls;
        let names: Vec<&str> = whole.iter().map(|call| call.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "ToolSearch",
                "mcp__wf__take",
                "Bash",
                "Bash",
                "mcp__wf__run_check",
                "mcp__wf__submit"
            ]
        );
    }

    #[test]
    fn an_item_whose_shape_changed_is_named_beside_the_calls_still_read() {
        let home = tempfile::tempdir().unwrap();
        let mut payloads: Vec<String> = RECORDED.lines().map(String::from).collect();
        let run_check = payloads
            .iter()
            .position(|payload| payload.contains(r#""toolName":"mcp__wf__run_check""#))
            .unwrap();
        payloads[run_check] = payloads[run_check].replace(r#""toolName""#, r#""tool""#);
        let submit = payloads
            .iter()
            .position(|payload| payload.contains(r#""toolName":"mcp__wf__submit""#))
            .unwrap();
        payloads[submit] =
            payloads[submit].replace(r#""type":"dynamic_tool""#, r#""type":"tool_call""#);
        store_with(
            home.path(),
            &payloads.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let copied = thread_calls(
            Some(home.path()),
            RECORDED_THREAD,
            at("2026-12-11T04:57:55.200Z"),
            at("2026-12-11T04:58:02Z"),
        )
        .unwrap();
        assert_eq!(copied.calls.len(), 2, "{copied:?}");
        assert_eq!(
            copied.not_understood,
            ["a dynamic_tool item", "a tool_call item"]
        );

        let every_call_changed: Vec<String> = payloads
            .iter()
            .map(|payload| payload.replace(r#""type":"command_execution""#, r#""type":"shell""#))
            .collect();
        let all = tempfile::tempdir().unwrap();
        store_with(
            all.path(),
            &every_call_changed
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        );
        let not_copied = thread_calls(
            Some(all.path()),
            RECORDED_THREAD,
            at("2026-12-11T04:57:55.200Z"),
            at("2026-12-11T04:58:02Z"),
        )
        .unwrap_err();
        assert!(
            not_copied
                .to_string()
                .ends_with("a shell item, a shell item, a dynamic_tool item, a tool_call item"),
            "{not_copied}"
        );
    }

    #[test]
    fn a_long_command_is_cut_as_a_lanes_is() {
        let home = tempfile::tempdir().unwrap();
        let long = "x".repeat(crate::claude::BASH_COMMAND_CHARS + 10);
        let payloads: Vec<String> = RECORDED
            .lines()
            .map(|payload| payload.replace("pwd; git status --short", &long))
            .collect();
        store_with(
            home.path(),
            &payloads.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let copied = thread_calls(
            Some(home.path()),
            RECORDED_THREAD,
            at("2026-12-11T04:57:55.200Z"),
            at("2026-12-11T04:58:02Z"),
        )
        .unwrap();
        assert_eq!(
            copied.calls[0].input.chars().count(),
            crate::claude::BASH_COMMAND_CHARS
        );
    }

    #[test]
    fn a_missing_or_changed_store_says_why_and_copies_nothing() {
        let home = tempfile::tempdir().unwrap();
        let from = at("2026-12-11T04:00:10Z");
        let to = at("2026-12-11T04:05:00Z");
        assert!(matches!(
            thread_calls(Some(home.path()), THREAD, from, to),
            Err(NotCopied::NoStore(_))
        ));
        assert_eq!(thread_calls(None, THREAD, from, to), Err(NotCopied::NoHome));

        let store = home.path().join(T3_STORE);
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        Connection::open(&store)
            .unwrap()
            .execute_batch("CREATE TABLE renamed (thread_id TEXT)")
            .unwrap();
        let unreadable = thread_calls(Some(home.path()), THREAD, from, to).unwrap_err();
        assert!(
            unreadable
                .to_string()
                .contains("its format may have changed"),
            "{unreadable}"
        );

        let other = tempfile::tempdir().unwrap();
        store_with(other.path(), &ITEM_KINDS.lines().collect::<Vec<_>>());
        assert!(matches!(
            thread_calls(Some(other.path()), "mcp:another", from, to),
            Err(NotCopied::NoCalls { .. })
        ));
    }
}
