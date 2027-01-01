use std::path::Path;

use serde_json::{Value, json};

use super::{App, Call, Event, Heard, Moment, Step, claude_code};

const SHELL: &str = "Bash";
pub const PATCH: &str = "apply_patch";
const CHANGE_NO_FILE: [&str; 3] = ["spawn_agent", "update_plan", "view_image"];
const ONLY_READ: [&str; 2] = ["update_plan", "view_image"];

const EXIT_CODE: [&str; 2] = ["Exit code:", "Process exited with code"];
const OUTPUT_BEGINS: &str = "Output:";

const ADDS: &str = "*** Add File: ";
const DELETES: &str = "*** Delete File: ";
const UPDATES: &str = "*** Update File: ";
const MOVES_TO: &str = "*** Move to: ";
const PATCH_BEGINS: &str = "*** Begin Patch";
const PATCH_ENDS: &str = "*** End Patch";

pub fn call_that_runs(command: &str) -> Call {
    Call {
        id: None,
        tool: SHELL.to_owned(),
        input: json!({ "command": command }),
    }
}

pub fn call_that_edits(file: &Path) -> Call {
    let file = file.display();
    Call {
        id: None,
        tool: PATCH.to_owned(),
        input: json!({
            "command": format!("{PATCH_BEGINS}\n{UPDATES}{file}\n@@\n+\n{PATCH_ENDS}\n"),
        }),
    }
}

pub fn shell_command(call: &Call) -> Option<&str> {
    match call.tool.as_str() {
        SHELL => call.input["command"].as_str(),
        _ => None,
    }
}

pub fn says_what_it_does_in(tool: &str) -> Option<&'static str> {
    matches!(tool, SHELL | PATCH).then_some("command")
}

pub fn what_makes_it_the_same_call(call: &Call) -> Value {
    claude_code::what_makes_it_the_same_call(call)
}

pub fn exit_code(answer: &Value) -> Option<i64> {
    answer
        .as_str()?
        .lines()
        .take_while(|line| line.trim_end() != OUTPUT_BEGINS)
        .find_map(|line| {
            EXIT_CODE
                .iter()
                .find_map(|says| line.strip_prefix(says)?.trim().parse().ok())
        })
}

pub fn printed(answer: &Value) -> Option<String> {
    let text = answer.as_str()?;
    let after_the_head = text
        .split_once(&format!("\n{OUTPUT_BEGINS}\n"))
        .map(|(_, printed)| printed);
    Some(after_the_head.unwrap_or(text).to_owned())
}

pub fn only_reads(call: &Call) -> bool {
    ONLY_READ.contains(&call.tool.as_str())
}

pub fn changes_no_file(call: &Call) -> bool {
    CHANGE_NO_FILE.contains(&call.tool.as_str())
}

pub fn begins_a_patch(text: &str) -> bool {
    text.lines().any(|line| line.trim() == PATCH_BEGINS)
}

pub fn edited_files(call: &Call) -> Vec<&Path> {
    named_in_the_patch_of(call).edited
}

pub fn removed_files(call: &Call) -> Vec<&Path> {
    named_in_the_patch_of(call).removed
}

#[derive(Default)]
pub struct Named<'a> {
    pub edited: Vec<&'a Path>,
    pub removed: Vec<&'a Path>,
}

fn named_in_the_patch_of(call: &Call) -> Named<'_> {
    match call.tool.as_str() {
        PATCH => call.input["command"].as_str().map(named_in),
        _ => None,
    }
    .unwrap_or_default()
}

pub fn added_by_the_patch_of(call: &Call) -> Option<String> {
    let patch = call.input["command"]
        .as_str()
        .filter(|_| call.tool == PATCH)?;
    let added: Vec<&str> = patch
        .lines()
        .filter_map(|line| line.strip_prefix('+'))
        .collect();
    Some(added.join("\n"))
}

pub fn named_in(patch: &str) -> Named<'_> {
    let mut named = Named::default();
    let mut updated_until_here = None;
    let mut among_context_lines = false;
    for line in patch.lines() {
        let line = if among_context_lines {
            line.trim_end()
        } else {
            line.trim()
        };
        let may_move = updated_until_here.take();
        if line == PATCH_ENDS {
            break;
        }
        if let Some(file) = line.strip_prefix(ADDS) {
            put(&mut named.edited, file);
            named.removed.retain(|removed| *removed != Path::new(file));
            among_context_lines = false;
        } else if let Some(file) = line.strip_prefix(DELETES) {
            put(&mut named.edited, file);
            put(&mut named.removed, file);
            among_context_lines = false;
        } else if let Some(file) = line.strip_prefix(UPDATES) {
            put(&mut named.edited, file);
            updated_until_here = Some(file);
            among_context_lines = true;
        } else if let (Some(from), Some(to)) = (may_move, line.strip_prefix(MOVES_TO)) {
            put(&mut named.edited, to);
            named.removed.retain(|removed| *removed != Path::new(to));
            if from != to {
                put(&mut named.removed, from);
            }
        }
    }
    named
}

fn put<'a>(files: &mut Vec<&'a Path>, file: &'a str) {
    let file = Path::new(file);
    if !files.contains(&file) {
        files.push(file);
    }
}

pub fn event(input: &[u8], step: Option<Step>) -> Option<Event> {
    let event = claude_code::event(input, step)?;
    Some(Event {
        app: App::Codex,
        ..event
    })
}

pub fn reply(moment: &Moment, heard: &Heard) -> Option<Value> {
    claude_code::reply(moment, heard)
}

#[cfg(test)]
mod tests;
