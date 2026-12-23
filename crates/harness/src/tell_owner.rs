use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use wf::{SessionTool, ToolFn, ToolScope, Value, json};

pub const TOOL: &str = "tell_owner";
pub const OBSERVED: &str = "told_owner";
pub const HEADING: &str = "## What to try, in the worker's words";
pub const NOTHING_RECORDED: &str = "The worker recorded nothing to try.";

const KEPT_IN_THE_GIT_DIR: &str = "wfactory-told-owner.json";
const SECTION_END: &str = "---";
const DIFFERENCE: &str = "left_out_or_added";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    #[serde(rename = "try")]
    to_try: String,
    shows: String,
    scope: Scope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    AsAsked,
    Narrower { left_out: String },
    Wider { added: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Said {
    #[serde(rename = "try")]
    to_try: String,
    shows: String,
    scope: SaidScope,
    left_out_or_added: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SaidScope {
    AsAsked,
    Narrower,
    Wider,
}

impl Told {
    fn read(arguments: &Value) -> Result<Told, String> {
        let said: Said =
            serde_path_to_error::deserialize(arguments).map_err(|error| error.to_string())?;
        let difference = |what: &str| match &said.left_out_or_added {
            Some(text) => one_line(DIFFERENCE, text),
            None => Err(format!("{DIFFERENCE} is missing: name what was {what}")),
        };
        let scope = match said.scope {
            SaidScope::Narrower => Scope::Narrower {
                left_out: difference("left out")?,
            },
            SaidScope::Wider => Scope::Wider {
                added: difference("added")?,
            },
            SaidScope::AsAsked if said.left_out_or_added.is_some() => {
                return Err(format!(
                    "{DIFFERENCE} is set while scope is as_asked: leave it out, or set scope to narrower or wider"
                ));
            }
            SaidScope::AsAsked => Scope::AsAsked,
        };
        Ok(Told {
            to_try: one_line("try", &said.to_try)?,
            shows: one_line("shows", &said.shows)?,
            scope,
        })
    }

    fn section(&self) -> String {
        let scope = match &self.scope {
            Scope::AsAsked => String::from("as asked"),
            Scope::Narrower { left_out } => format!("narrower than asked. Left out: {left_out}"),
            Scope::Wider { added } => format!("wider than asked. Added: {added}"),
        };
        format!(
            "    {}\n\nShows: {}\n\nScope: {scope}",
            self.to_try, self.shows
        )
    }
}

fn one_line(field: &str, text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{field} is empty: write one line"));
    }
    if text.contains(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
        return Err(format!(
            "{field} holds a line break or another control character: write one line"
        ));
    }
    Ok(text.to_owned())
}

pub fn tool() -> SessionTool {
    SessionTool {
        name: TOOL.into(),
        description: "Record what the owner can try to see the change you made in this unit, and whether it kept to the request. The pull request shows it below your report. Call it before you submit done. A later call replaces an earlier one. A review does not call it.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "try": {
                    "type": "string",
                    "description": "On one line, the one command to run or thing to look at that shows the change"
                },
                "shows": {
                    "type": "string",
                    "description": "One sentence on what it shows"
                },
                "scope": {
                    "type": "string",
                    "enum": ["as_asked", "narrower", "wider"],
                    "description": "How the change compares with the request. as_asked: all of it and nothing more. narrower: part of it was left out. wider: something was added."
                },
                (DIFFERENCE): {
                    "type": "string",
                    "description": "On one line, what was left out or added. Needed unless scope is as_asked, and refused with as_asked"
                }
            },
            "required": ["try", "shows", "scope"],
            "additionalProperties": false
        }),
        call: ToolFn::OnUnit(tell),
    }
}

fn tell(scope: &ToolScope<'_>, arguments: &Value) -> Result<String, String> {
    let told = Told::read(arguments)?;
    let path = kept_at(scope.workspace)?;
    let kept = serde_json::to_vec(&told).map_err(|error| error.to_string())?;
    std::fs::write(&path, kept)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    Ok("Recorded for the pull request. Another call replaces it.".into())
}

pub fn told(work_tree: &Path) -> Result<Option<Told>, String> {
    let path = kept_at(work_tree)?;
    match std::fs::read(&path) {
        Ok(kept) => serde_json::from_slice(&kept)
            .map(Some)
            .map_err(|error| format!("cannot read {}: {error}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

fn kept_at(work_tree: &Path) -> Result<PathBuf, String> {
    let asked = Command::new("git")
        .current_dir(work_tree)
        .args(["rev-parse", "--path-format=absolute", "--git-path"])
        .arg(KEPT_IN_THE_GIT_DIR)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !asked.status.success() {
        return Err(format!(
            "git cannot name the git directory of {}: {}",
            work_tree.display(),
            String::from_utf8_lossy(&asked.stderr).trim()
        ));
    }
    let path = String::from_utf8(asked.stdout).map_err(|error| error.to_string())?;
    Ok(PathBuf::from(path.trim_end_matches('\n')))
}

pub fn below(report: &str, told: Option<&Told>) -> String {
    let section = told.map_or_else(|| NOTHING_RECORDED.to_owned(), Told::section);
    format!("{report}\n\n{HEADING}\n\n{section}\n\n{SECTION_END}")
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use wf::{Submitter, Unit};

    pub fn call(unit: &Unit, workspace: &Path, arguments: &Value) -> Result<String, String> {
        let ToolFn::OnUnit(call) = tool().call else {
            return Err(format!("{TOOL} must be given its unit"));
        };
        call(
            &ToolScope {
                unit,
                attempt: unit.attempt,
                submitter: Submitter::Session,
                session: "a session",
                workspace,
                answers: &[],
            },
            arguments,
        )
    }

    fn with(field: &str, value: Value) -> Value {
        let mut arguments = json!({"try": "greet --loud", "shows": "It shouts.", "scope": "wider", "left_out_or_added": "a flag"});
        arguments[field] = value;
        arguments
    }

    #[test]
    fn anything_but_the_typed_input_is_refused_by_the_name_of_its_field() {
        assert!(Told::read(&with("scope", json!("narrower"))).is_ok());
        for (field, value) in [
            ("try", json!("cd greet\ngreet --loud")),
            ("try", json!("greet\r--loud")),
            ("try", json!("greet\u{2028}--loud")),
            ("try", json!(" ")),
            ("try", json!(3)),
            ("shows", json!("It shouts.\nTwice.")),
            ("shows", json!("")),
            ("shows", Value::Null),
            ("scope", json!("mostly")),
            ("left_out_or_added", json!("  ")),
            ("left_out_or_added", json!("a flag\nand a file")),
            ("left_out_or_added", Value::Null),
            ("why", json!("because")),
        ] {
            let refused = Told::read(&with(field, value.clone()));
            assert!(
                matches!(&refused, Err(why) if why.contains(field)),
                "{field} as {value}: {refused:?}"
            );
        }
        for field in ["try", "shows", "scope", "left_out_or_added"] {
            let mut arguments = with("scope", json!("narrower"));
            arguments
                .as_object_mut()
                .and_then(|fields| fields.remove(field));
            let refused = Told::read(&arguments);
            assert!(
                matches!(&refused, Err(why) if why.contains(field)),
                "without {field}: {refused:?}"
            );
        }
        let as_asked = Told::read(&with("scope", json!("as_asked")));
        assert!(
            matches!(&as_asked, Err(why) if why.contains("left_out_or_added")),
            "{as_asked:?}"
        );
    }

    #[test]
    fn the_section_holds_the_command_what_it_shows_and_the_scope() -> Result<(), String> {
        for (scope, difference, reads) in [
            ("as_asked", None, "as asked"),
            (
                "narrower",
                Some("the whisper"),
                "narrower than asked. Left out: the whisper",
            ),
            ("wider", Some("a flag"), "wider than asked. Added: a flag"),
        ] {
            let told = Told::read(&json!({
                "try": "greet `whoami` | cat\n",
                "shows": "It shouts.",
                "scope": scope,
                "left_out_or_added": difference
            }))?;
            assert_eq!(
                below("wrote it", Some(&told)),
                format!(
                    "wrote it\n\n{HEADING}\n\n    greet `whoami` | cat\n\nShows: It shouts.\n\nScope: {reads}\n\n---"
                )
            );
        }
        Ok(())
    }
}
