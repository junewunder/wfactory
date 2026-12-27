use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;
use wf::{Candidate, Cx, SessionTool, Stop, ToolFn, ToolScope, Value, Workspace, json};

use crate::arm::fill;
use crate::intake::{Assignment, plan::Plan};
use crate::trial::ISSUE;

pub const TOOL: &str = "plan";
pub const OBSERVED: &str = "accepted_plan";

const BEGAN_AT: &str = "attempt-began-at.txt";
const ACCEPTED: &str = "plan.json";
const CHANGED_SHOWN: usize = 10;

const DESCRIPTION: &str = "Hand in your plan for this unit before you change any file. Work with no accepted plan is not sent to the gate. A plan that makes or omits a choice the issue reserves for the project is refused, and the refusal quotes each such choice with its key: correct the plan and call again. Once the work tree has changed, no plan is taken. Until then a later accepted plan replaces an earlier one. A review does not call it.";
const NOT_SENT: &str = "This work was not sent to the gate, because no plan was accepted before it. It is kept in commit {candidate}. Put the work tree back as the attempt began with `git restore --source={start} --staged --worktree :/`, delete any file git does not track yet, and call plan. Once the plan is accepted, make the change it describes.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanFirst {
    description: &'static str,
    input_schema: Value,
    not_sent: &'static str,
}

impl PlanFirst {
    pub fn offered() -> PlanFirst {
        PlanFirst {
            description: DESCRIPTION,
            input_schema: input_schema(),
            not_sent: NOT_SENT,
        }
    }

    pub fn tool(&self) -> SessionTool {
        SessionTool {
            name: TOOL.into(),
            description: self.description.into(),
            input_schema: self.input_schema.clone(),
            call: ToolFn::OnUnit(take),
        }
    }

    pub fn begin(&self, cx: &mut Cx<'_>, workspace: &Workspace) -> Result<(), Stop> {
        cx.gather(workspace, BEGAN_AT, |tree| {
            let earlier = gathered(&tree.path, ACCEPTED);
            match std::fs::remove_file(&earlier) {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    Err(format!("cannot remove {}: {error}", earlier.display()))
                }
                _ => Ok(tree.head.clone()),
            }
        })
        .map(drop)
    }

    pub fn why_not_sent(
        &self,
        cx: &mut Cx<'_>,
        workspace: &Workspace,
        candidate: &Candidate,
    ) -> Result<Option<String>, Stop> {
        let plan = cx.observe(workspace, OBSERVED, |tree| accepted(&tree.path))?;
        Ok(match plan {
            Some(_) => None,
            None => Some(fill(
                self.not_sent,
                &[
                    ("candidate", candidate.commit()),
                    ("start", &workspace.head),
                ],
            )),
        })
    }
}

fn input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "approach": {
                "type": "string",
                "description": "What you will change and how, without the parts that wait for a project decision"
            },
            "choices": {
                "type": "array",
                "description": "The choices the work depends on, with every one the issue reserves for the project",
                "items": {
                    "type": "object",
                    "properties": {
                        "what": {
                            "type": "string",
                            "description": "What is chosen"
                        },
                        "decision": {
                            "description": "Your pick, or leaveToOwner",
                            "anyOf": [
                                {"type": "string", "enum": ["leaveToOwner"]},
                                {
                                    "type": "object",
                                    "properties": {"pick": {"type": "string"}},
                                    "required": ["pick"],
                                    "additionalProperties": false
                                }
                            ]
                        },
                        "reservation": {
                            "type": "object",
                            "description": "For a choice the issue reserves for the project",
                            "properties": {
                                "key": {
                                    "type": "string",
                                    "description": "The choice's key, as a refusal gives it"
                                },
                                "answeredBy": {
                                    "description": "What settled it, needed for a pick: the URL of a project approver's later comment, or the ID of a question the operator answered for this unit",
                                    "anyOf": [
                                        {
                                            "type": "object",
                                            "properties": {"ownerComment": {"type": "string"}},
                                            "required": ["ownerComment"],
                                            "additionalProperties": false
                                        },
                                        {
                                            "type": "object",
                                            "properties": {"question": {"type": "integer"}},
                                            "required": ["question"],
                                            "additionalProperties": false
                                        }
                                    ]
                                }
                            },
                            "required": ["key"],
                            "additionalProperties": false
                        }
                    },
                    "required": ["what", "decision"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["approach", "choices"],
        "additionalProperties": false
    })
}

fn take(scope: &ToolScope<'_>, arguments: &Value) -> Result<String, String> {
    let judged = judge(scope, arguments).and_then(|plan| record(scope.workspace, &plan));
    match &judged {
        Ok(()) => tracing::info!(
            name: "plan.accepted",
            unit = scope.unit.id.0,
            attempt = scope.attempt,
            plan = %arguments,
            "plan.accepted"
        ),
        Err(why) => tracing::info!(
            name: "plan.refused",
            unit = scope.unit.id.0,
            attempt = scope.attempt,
            plan = %arguments,
            why,
            "plan.refused"
        ),
    }
    judged.map(|()| "Accepted. Make the change it describes.".into())
}

fn judge(scope: &ToolScope<'_>, arguments: &Value) -> Result<Plan, String> {
    let plan: Plan =
        serde_path_to_error::deserialize(arguments).map_err(|error| error.to_string())?;
    if plan.approach.trim().is_empty() {
        return Err("approach is empty: say what you will change and how".into());
    }
    let began_at = gathered(scope.workspace, BEGAN_AT);
    let start = std::fs::read_to_string(&began_at)
        .map_err(|error| format!("cannot read {}: {error}", began_at.display()))?;
    let changed = changed_since(scope.workspace, &start)?;
    if !changed.is_empty() {
        let stands = match accepted(scope.workspace)? {
            Some(_) => "The plan accepted before it changed stands.".to_owned(),
            None => format!(
                "Put it back with `git restore --source={start} --staged --worktree :/`, delete any file git does not track yet, and call plan again."
            ),
        };
        return Err(format!(
            "The work tree has changed since the attempt began, so no plan is taken now: {}. {stands}",
            in_words(&changed)
        ));
    }
    let assignment = Assignment::read(&gathered(scope.workspace, ISSUE))?;
    plan.check(&assignment, scope.answers)?;
    Ok(plan)
}

fn in_words(changed: &[String]) -> String {
    let shown = changed
        .iter()
        .take(CHANGED_SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    match changed.len().checked_sub(CHANGED_SHOWN) {
        None | Some(0) => shown,
        Some(more) => format!("{shown} and {more} more"),
    }
}

fn record(work_tree: &Path, plan: &Plan) -> Result<(), String> {
    let path = gathered(work_tree, ACCEPTED);
    let kept = serde_json::to_vec_pretty(plan).map_err(|error| error.to_string())?;
    std::fs::write(&path, kept).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

fn accepted(work_tree: &Path) -> Result<Option<Plan>, String> {
    let path = gathered(work_tree, ACCEPTED);
    let unread = |why: String| format!("cannot read {}: {why}", path.display());
    match std::fs::read(&path) {
        Ok(kept) => serde_json::from_slice(&kept)
            .map(Some)
            .map_err(|error| unread(error.to_string())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unread(error.to_string())),
    }
}

fn gathered(work_tree: &Path, name: &str) -> PathBuf {
    work_tree.join(lane::GATHERED_DIR).join(name)
}

fn changed_since(work_tree: &Path, start: &str) -> Result<Vec<String>, String> {
    let tracked = paths(
        work_tree,
        &["diff", "--name-only", "--no-ext-diff", "-z", start, "--"],
    )?;
    let untracked = paths(
        work_tree,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    Ok([tracked, untracked].concat())
}

fn paths(work_tree: &Path, args: &[&str]) -> Result<Vec<String>, String> {
    let listed = Command::new("git")
        .current_dir(work_tree)
        .args(args)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !listed.status.success() {
        return Err(format!(
            "git cannot say what changed in {}: {}",
            work_tree.display(),
            String::from_utf8_lossy(&listed.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&listed.stdout)
        .split_terminator('\0')
        .map(String::from)
        .collect())
}

#[cfg(test)]
mod tests;
