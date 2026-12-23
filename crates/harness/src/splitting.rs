use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wf::{
    Cx, Factory, Gh, Outcome, Said, SessionTool, Stop, Submitter, ToolFn, ToolScope, Value,
    Workspace, json,
};

use crate::intake::Assignment;
use crate::intake::split::{CheckedSplit, Split};
use crate::issue_work::ASSIGNMENT;

pub const SPLITTING: Splitting = Splitting { on: false };

const TOOL: &str = "split";
const OBSERVED: &str = "declared_split";
const DECLARED: &str = "split.json";
const FILED: &str = "filed-pieces.json";
const REHEARSED: &str = "WFACTORY_REHEARSE_SPLITTING";
const ON: &str = "on";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Splitting {
    on: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Declared {
    session: String,
    split: Value,
}

impl Splitting {
    pub fn in_force() -> Splitting {
        let rehearsed =
            cfg!(debug_assertions) && std::env::var_os(REHEARSED).is_some_and(|value| value == ON);
        Splitting {
            on: SPLITTING.on || rehearsed,
        }
    }

    pub fn register(self, factory: Factory) -> Factory {
        if self.on {
            factory.env(REHEARSED, ON).tool(tool())
        } else {
            factory
        }
    }

    pub fn files_pieces_with(self, gh: &Gh) -> Option<Gh> {
        self.on.then(|| gh.clone())
    }
}

fn tool() -> SessionTool {
    SessionTool {
        name: TOOL.into(),
        description: "Declare that the issue you were given is several changes that should land apart, instead of building it. Call it before you change anything, then submit done. The harness files each piece as a proposed issue under this one, with your order as native blockers, and the unit ends with nothing landed: whatever is in the work tree is left behind. A split that is refused says why and leaves nothing recorded, and you can correct it or work the issue whole. The last call counts, and only if the session that made it is the one that submits done or cant. Do not call it to fix a pull request that is already open, or in a review.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "issue": {
                    "type": "object",
                    "description": "The issue you were given",
                    "properties": {
                        "repo": { "type": "string", "description": "Its repository, as owner/name" },
                        "number": { "type": "integer", "description": "Its number" }
                    },
                    "required": ["repo", "number"],
                    "additionalProperties": false
                },
                "pieces": {
                    "type": "array",
                    "description": "Two or more changes that together are the whole issue. At least one must be able to start without an answer from the owner",
                    "items": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string", "description": "A short name of its own in lowercase letters, digits and dashes" },
                            "title": { "type": "string", "description": "The title of its issue" },
                            "reason": { "type": "string", "description": "Why it is wanted, copied word for word from the issue's body" },
                            "change": { "type": "string", "description": "What changes, for a worker who reads only this piece" },
                            "doneWhen": {
                                "type": "array",
                                "description": "What shows that this piece alone is done",
                                "items": { "type": "string" }
                            },
                            "needs": {
                                "type": "array",
                                "description": "The keys of the pieces that must land before it",
                                "items": { "type": "string" }
                            },
                            "question": { "type": "string", "description": "What the owner must decide before it can start, if anything" }
                        },
                        "required": ["key", "title", "reason", "change", "doneWhen"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["issue", "pieces"],
            "additionalProperties": false
        }),
        call: ToolFn::OnUnit(declare),
    }
}

fn declare(scope: &ToolScope<'_>, arguments: &Value) -> Result<String, String> {
    if scope.submitter == Submitter::Review {
        return Err("A review cannot split the issue. If the change should have been several, say so in your findings.".into());
    }
    let path = declared_at(scope.workspace);
    forget(&path)?;
    let kept = accepted(scope, arguments).map_err(|why| {
        format!("{why}\nNo split is recorded: correct it and call {TOOL} again, or work the issue whole.")
    })?;
    std::fs::write(&path, kept)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    Ok("Recorded. Submit done now: the pieces are filed as proposed issues and nothing in this work tree lands. Another call replaces this split.".into())
}

fn accepted(scope: &ToolScope<'_>, arguments: &Value) -> Result<Vec<u8>, String> {
    let split: Split =
        serde_path_to_error::deserialize(arguments).map_err(|error| error.to_string())?;
    let kept = serde_json::to_value(&split)
        .and_then(|split| {
            serde_json::to_vec(&Declared {
                session: scope.session.to_owned(),
                split,
            })
        })
        .map_err(|error| error.to_string())?;
    split.check(&Assignment::read(
        &lane::gathered_dir(scope.workspace).join(ASSIGNMENT),
    )?)?;
    Ok(kept)
}

fn forget(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(format!("cannot remove {}: {error}", path.display()))
        }
        _ => Ok(()),
    }
}

fn declared(
    work_tree: &Path,
    finished: &str,
    assignment: &Assignment,
) -> Result<Option<CheckedSplit>, String> {
    let path = declared_at(work_tree);
    let kept = match std::fs::read(&path) {
        Ok(kept) => kept,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    let invalid = |why: String| format!("{} holds no valid split: {why}", path.display());
    let declared: Declared =
        serde_json::from_slice(&kept).map_err(|error| invalid(error.to_string()))?;
    if declared.session != finished {
        return Ok(None);
    }
    serde_json::from_value::<Split>(declared.split)
        .map_err(|error| error.to_string())
        .and_then(|split| split.check(assignment))
        .map(Some)
        .map_err(invalid)
}

fn declared_at(work_tree: &Path) -> PathBuf {
    lane::gathered_dir(work_tree).join(DECLARED)
}

pub fn finish_as_split(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    gh: &Gh,
    assignment: &Assignment,
    said: &Said,
) -> Result<Option<Outcome>, Stop> {
    let (Said::Done { session, .. } | Said::Cant { session, .. }) = said else {
        return Ok(None);
    };
    let Some(split) = cx.observe(workspace, OBSERVED, |tree| {
        declared(&tree.path, session.id(), assignment)
    })?
    else {
        return Ok(None);
    };
    let unit = cx.unit();
    let filed = cx.gather(workspace, FILED, |tree| {
        split
            .file(gh, &tree.path, unit)
            .map(|pieces| pieces.join("\n"))
            .map_err(|error| format!("cannot file the pieces of the split: {error:#}"))
    })?;
    let path = workspace.path.join(filed.relative_path());
    let pieces = std::fs::read_to_string(&path).map_err(|error| Stop::ObserveFailed {
        name: FILED.into(),
        why: format!("cannot read {}: {error}", path.display()),
    })?;
    Ok(Some(Outcome::Finished {
        note: format!("split into {}", pieces.replace('\n', ", ")),
    }))
}

#[cfg(test)]
mod tests;
