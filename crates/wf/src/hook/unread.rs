use serde_json::{Map, Value};

use super::{App, Call, Event, Moment, claude_code, codex, cursor};

const NAMED_AT_MOST: usize = 20;
const LONGEST_NAME: usize = 40;

impl App {
    fn says_what_it_does_in(self, tool: &str) -> Option<&'static str> {
        match self {
            App::ClaudeCode | App::Gemini => claude_code::says_what_it_does_in(tool),
            App::Codex => codex::says_what_it_does_in(tool),
            App::Copilot => {
                claude_code::says_what_it_does_in(tool).or(codex::says_what_it_does_in(tool))
            }
            App::Cursor => {
                claude_code::says_what_it_does_in(tool).or(cursor::says_what_it_does_in(tool))
            }
        }
    }

    fn unread_in(self, call: &Call) -> Option<String> {
        let field = self.says_what_it_does_in(&call.tool)?;
        if call.input[field].is_string() || cursor::deleted_file(call).is_some() {
            return None;
        }
        let has = match &call.input {
            Value::Object(fields) => format!("its input has {}", names_of(fields)),
            _ => String::from("its input has no fields"),
        };
        Some(format!("{} names no {field}: {has}", call.tool))
    }
}

impl Event {
    pub(crate) fn input_judged(&self, ran_already: bool) -> Option<(App, Result<(), String>)> {
        let call = match &self.moment {
            Moment::BeforeTool(call) => call,
            Moment::AfterTool { call, .. } if ran_already => call,
            _ => return None,
        };
        let read = self.app.unread_in(call).map_or(Ok(()), Err);
        Some((self.app, read))
    }
}

fn is_a_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= LONGEST_NAME
        && text
            .chars()
            .all(|letter| letter.is_ascii_alphanumeric() || letter == '_')
}

fn names_of(fields: &Map<String, Value>) -> String {
    let mut names: Vec<&str> = fields
        .keys()
        .map(String::as_str)
        .filter(|name| is_a_name(name))
        .collect();
    names.sort_unstable();
    names.truncate(NAMED_AT_MOST);
    if names.is_empty() {
        String::from("no fields")
    } else {
        format!("the fields {}", names.join(", "))
    }
}

pub(crate) fn why_unread(input: &[u8]) -> String {
    let Ok(Value::Object(fields)) = serde_json::from_slice(input) else {
        return String::from("it is no JSON object");
    };
    let moment = fields
        .get("hook_event_name")
        .and_then(Value::as_str)
        .filter(|name| is_a_name(name))
        .map_or_else(|| String::from("a moment it does not name"), str::to_owned);
    format!("{moment} has {}", names_of(&fields))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::{Value, json};

    use super::why_unread;
    use crate::hook::{App, Call};

    const APPS: [App; 5] = [
        App::ClaudeCode,
        App::Codex,
        App::Copilot,
        App::Cursor,
        App::Gemini,
    ];

    fn call(tool: &str, input: Value) -> Call {
        Call {
            id: None,
            tool: tool.to_owned(),
            input,
        }
    }

    #[test]
    fn a_shell_call_or_an_edit_whose_field_was_renamed_is_unread_and_every_other_call_is_read() {
        for app in APPS {
            let shell = call("Bash", json!({"cmd": "a secret"}));
            assert_eq!(
                app.unread_in(&shell).unwrap(),
                "Bash names no command: its input has the fields cmd"
            );
            for read in [
                app.call_that_runs("ls"),
                app.call_that_edits(Path::new("a.rs")),
                call("Read", json!({})),
                call("mcp__wf__submit", json!({"report": "a"})),
            ] {
                assert_eq!(app.unread_in(&read), None, "{app}: {read:?}");
            }
            let mut edit = app.call_that_edits(Path::new("a.rs"));
            edit.input = json!("a secret");
            let why = app.unread_in(&edit).unwrap();
            assert!(why.ends_with("its input has no fields"), "{why}");
        }
        for (field, is_read) in [("path", true), ("file_path", true), ("target", false)] {
            let delete = call("Delete", json!({field: "a.rs"}));
            assert_eq!(App::Cursor.unread_in(&delete).is_none(), is_read, "{field}");
        }
    }

    #[test]
    fn why_input_is_unread_names_its_fields_and_nothing_they_hold() {
        let input = json!({"event": "PreToolUse", "a key with words": 1, "tool": "a secret"});
        assert_eq!(
            why_unread(input.to_string().as_bytes()),
            "a moment it does not name has the fields event, tool"
        );
        let input = json!({"hook_event_name": "PreToolUse", "session": "s1"});
        assert_eq!(
            why_unread(input.to_string().as_bytes()),
            "PreToolUse has the fields hook_event_name, session"
        );
        assert_eq!(why_unread(b"a secret"), "it is no JSON object");
    }
}
