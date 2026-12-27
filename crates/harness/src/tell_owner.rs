use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use goals::{Pick, Scope, Told};
use serde::Deserialize;
use wf::{SessionTool, ToolFn, ToolScope, Value, json};

pub const TOOL: &str = "tell_owner";
pub const HEADING: &str = "## What to try, in the worker's words";
pub const NOTHING_RECORDED: &str = "The worker recorded nothing to try.";
pub const PICKED_HEADING: &str = "## What the worker picked without asking";
pub const NOTHING_PICKED: &str = "Nothing was picked.";
pub const PICKS_NOT_RECORDED: &str =
    "Not recorded: the worker did not say whether it picked anything.";

const KEPT_IN_THE_GIT_DIR: &str = "wfactory-told-owner.json";
const SECTION_END: &str = "---";
const DIFFERENCE: &str = "left_out_or_added";
const PICKED: &str = "picked";
const OTHER_CHOICE: &str = "other_choice";
const MOST_PICKED: usize = 5;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Said {
    #[serde(rename = "try")]
    to_try: String,
    shows: String,
    scope: SaidScope,
    left_out_or_added: Option<String>,
    picked: Option<Vec<SaidPick>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaidPick {
    what: Option<String>,
    other_choice: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SaidScope {
    AsAsked,
    Narrower,
    Wider,
}

fn picks_in(said: Option<&[SaidPick]>) -> Result<Vec<Pick>, String> {
    let said = said.ok_or_else(|| {
        format!("{PICKED} is missing: list what you picked without asking, or give an empty list when you picked nothing")
    })?;
    if said.len() > MOST_PICKED {
        return Err(format!(
            "{PICKED} has {} lines, and line {} is one too many: keep the {MOST_PICKED} a user would notice most",
            said.len(),
            MOST_PICKED + 1
        ));
    }
    said.iter()
        .enumerate()
        .map(|(nth, pick)| {
            let part = |name: &str, text: &Option<String>| {
                let field = format!("line {} of {PICKED}: {name}", nth + 1);
                match text {
                    Some(text) => one_line(&field, text),
                    None => Err(format!("{field} is missing: write one line")),
                }
            };
            Ok(Pick {
                what: part("what", &pick.what)?,
                other_choice: part(OTHER_CHOICE, &pick.other_choice)?,
            })
        })
        .collect()
}

fn told_by(arguments: &Value) -> Result<Told, String> {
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
        picked: Some(picks_in(said.picked.as_deref())?),
    })
}

fn section(told: &Told) -> String {
    let scope = match &told.scope {
        Scope::AsAsked => String::from("as asked"),
        Scope::Narrower { left_out } => format!("narrower than asked. Left out: {left_out}"),
        Scope::Wider { added } => format!("wider than asked. Added: {added}"),
    };
    format!(
        "    {}\n\nShows: {}\n\nScope: {scope}",
        told.to_try, told.shows
    )
}

fn picks_listed(picked: &[Pick]) -> String {
    if picked.is_empty() {
        return NOTHING_PICKED.to_owned();
    }
    let lines: Vec<String> = picked.iter().map(|pick| format!("- {pick}")).collect();
    lines.join("\n")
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
        description: "Record what the operator can try to see the change you made in this unit, whether it kept to the request, and what you picked without asking. The pull request shows it below your report. Call it before you submit done. A later call replaces an earlier one. A review does not call it.".into(),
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
                },
                (PICKED): {
                    "type": "array",
                    "description": format!("What the request left open and you settled without asking, at most {MOST_PICKED} lines. Nothing waits for them: the operator reads them and may change one. Give an empty list when there is none. List only what a user of the change would notice, for example what \"greet with no name says hello to the world\", other_choice \"greet with no name is refused\". How the code works does not belong here, for example \"the greeting is built in a function of its own\"."),
                    "items": {
                        "type": "object",
                        "properties": {
                            "what": {
                                "type": "string",
                                "description": "On one line, what you picked"
                            },
                            (OTHER_CHOICE): {
                                "type": "string",
                                "description": "On one line, what you would have picked otherwise"
                            }
                        },
                        "required": ["what", OTHER_CHOICE],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["try", "shows", "scope", PICKED],
            "additionalProperties": false
        }),
        call: ToolFn::OnUnit(tell),
    }
}

fn tell(scope: &ToolScope<'_>, arguments: &Value) -> Result<String, String> {
    let told = told_by(arguments)?;
    let path = in_the_git_dir(scope.workspace, KEPT_IN_THE_GIT_DIR)?;
    let kept = serde_json::to_vec(&told).map_err(|error| error.to_string())?;
    std::fs::write(&path, kept)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    Ok("Recorded for the pull request. Another call replaces it.".into())
}

pub fn told(work_tree: &Path) -> Result<Option<Told>, String> {
    let path = in_the_git_dir(work_tree, KEPT_IN_THE_GIT_DIR)?;
    match std::fs::read(&path) {
        Ok(kept) => serde_json::from_slice(&kept)
            .map(Some)
            .map_err(|error| format!("cannot read {}: {error}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

pub fn in_the_git_dir(work_tree: &Path, file: &str) -> Result<PathBuf, String> {
    let asked = Command::new("git")
        .current_dir(work_tree)
        .args(["rev-parse", "--path-format=absolute", "--git-path"])
        .arg(file)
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
    let what_to_try = told.map_or_else(|| NOTHING_RECORDED.to_owned(), section);
    let picked = told
        .and_then(|told| told.picked.as_deref())
        .map_or_else(|| PICKS_NOT_RECORDED.to_owned(), picks_listed);
    format!(
        "{report}\n\n{HEADING}\n\n{what_to_try}\n\n{PICKED_HEADING}\n\n{picked}\n\n{SECTION_END}"
    )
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
        let mut arguments = json!({"try": "greet --loud", "shows": "It shouts.", "scope": "wider", "left_out_or_added": "a flag", "picked": []});
        arguments[field] = value;
        arguments
    }

    #[test]
    fn anything_but_the_typed_input_is_refused_by_the_name_of_its_field() {
        assert!(told_by(&with("scope", json!("narrower"))).is_ok());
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
            ("picked", Value::Null),
            ("picked", json!("nothing")),
        ] {
            let refused = told_by(&with(field, value.clone()));
            assert!(
                matches!(&refused, Err(why) if why.contains(field)),
                "{field} as {value}: {refused:?}"
            );
        }
        for field in ["try", "shows", "scope", "left_out_or_added", "picked"] {
            let mut arguments = with("scope", json!("narrower"));
            arguments
                .as_object_mut()
                .and_then(|fields| fields.remove(field));
            let refused = told_by(&arguments);
            assert!(
                matches!(&refused, Err(why) if why.contains(field)),
                "without {field}: {refused:?}"
            );
        }
        let as_asked = told_by(&with("scope", json!("as_asked")));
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
            let told = told_by(&json!({
                "try": "greet `whoami` | cat\n",
                "shows": "It shouts.",
                "scope": scope,
                "left_out_or_added": difference,
                "picked": []
            }))?;
            assert_eq!(
                below("wrote it", Some(&told)),
                format!(
                    "wrote it\n\n{HEADING}\n\n    greet `whoami` | cat\n\nShows: It shouts.\n\nScope: {reads}\n\n{PICKED_HEADING}\n\n{NOTHING_PICKED}\n\n---"
                )
            );
        }
        Ok(())
    }

    fn picks(count: usize) -> Vec<Value> {
        (1..=count)
            .map(|nth| json!({"what": format!("pick {nth}"), "other_choice": format!("other {nth}")}))
            .collect()
    }

    #[test]
    fn a_sixth_pick_or_one_without_its_other_choice_is_refused_by_its_line() {
        assert!(told_by(&with(PICKED, json!(picks(MOST_PICKED)))).is_ok());
        let second = |pick: Value| json!([picks(1)[0], pick]);
        for (picked, says) in [
            (json!(picks(6)), "picked has 6 lines, and line 6 is"),
            (json!(picks(8)), "picked has 8 lines, and line 6 is"),
            (
                second(json!({"what": "it whispers"})),
                "line 2 of picked: other_choice is missing",
            ),
            (
                second(json!({"what": "it whispers", "other_choice": " "})),
                "line 2 of picked: other_choice is empty",
            ),
            (
                second(json!({"what": "it whispers", "other_choice": "it shouts\nor sings"})),
                "line 2 of picked: other_choice holds a line break",
            ),
            (
                second(json!({"other_choice": "it shouts"})),
                "line 2 of picked: what is missing",
            ),
            (
                second(json!({"what": "it whispers", "other_choice": "it shouts", "why": "late"})),
                "picked[1]",
            ),
        ] {
            let refused = told_by(&with(PICKED, picked.clone()));
            assert!(
                matches!(&refused, Err(why) if why.contains(says)),
                "{picked}: {refused:?}"
            );
        }
    }

    #[test]
    fn the_picks_have_a_heading_of_their_own_and_none_differs_from_not_recorded()
    -> Result<(), String> {
        let listed = |told: &Told| {
            let body = below("wrote it", Some(told));
            let (_, picked) = body
                .split_once(&format!("\n\n{PICKED_HEADING}\n\n"))
                .ok_or_else(|| format!("no heading: {body}"))?;
            Ok::<_, String>(picked.trim_end_matches(SECTION_END).trim_end().to_owned())
        };
        let mut told = told_by(&with(PICKED, json!(picks(2))))?;
        assert_eq!(
            listed(&told)?,
            "- pick 1 (the other choice: other 1)\n- pick 2 (the other choice: other 2)"
        );
        told.picked = Some(Vec::new());
        assert_eq!(listed(&told)?, NOTHING_PICKED);
        let mut kept_before = json!(told);
        kept_before
            .as_object_mut()
            .and_then(|kept| kept.remove(PICKED));
        let told: Told = serde_json::from_value(kept_before).map_err(|error| error.to_string())?;
        assert_eq!(told.picked, None);
        assert_eq!(listed(&told)?, PICKS_NOT_RECORDED);
        Ok(())
    }
}
