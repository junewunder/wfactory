use std::fs::File;

use wf::anyhow::{self, Context, Result};
use wf::{Factory, Gh, SessionTool, ToolFn, ToolScope, Unit, Value, json};

use crate::intake::defect::{CheckedDefect, Defect};
use crate::intake::issues::Issues;
use crate::intake::voice::Named;
use crate::rehearsal;

pub const DEFECT_REPORTS: DefectReports = DefectReports { on: false };

const TOOL: &str = "report_defect";
const REHEARSED: &str = "WFACTORY_REHEARSE_DEFECT_REPORTS";
const LOCK_FILE: &str = "defect-reports.lock";
const OPEN_ISSUES: &str = "issues?state=open&per_page=100";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefectReports {
    on: bool,
}

impl DefectReports {
    pub fn in_force() -> DefectReports {
        DefectReports {
            on: DEFECT_REPORTS.on || rehearsal::asked_for_by(REHEARSED),
        }
    }

    pub fn register(self, factory: Factory) -> Factory {
        if self.on {
            factory.env(REHEARSED, rehearsal::ON).tool(tool())
        } else {
            factory
        }
    }
}

fn tool() -> SessionTool {
    SessionTool {
        name: TOOL.into(),
        description: "Report a defect you met that is not part of your assignment, instead of fixing it in your change or only mentioning it in your report. It is filed as a proposed issue for the owner to admit or close. If an open issue already reports the same command with the same first line of output, that issue gets a comment naming your unit and nothing new is filed. The answer is the issue's title and number. The issue can be read by anyone who can read the repository, so write ~ for a home directory and leave out names, hostnames and secrets. A refused report says what to correct and files nothing. While GitHub limits calls nothing is filed either, and the answer says until when: do not wait for it, but report the defect again after that. Either way, go on with your assignment and leave the defect as it is.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "observed": {
                    "type": "object",
                    "description": "What you saw, with no guess at why",
                    "properties": {
                        "command": { "type": "string", "description": "The command that was run, word for word" },
                        "output": { "type": "string", "description": "What it printed, word for word, starting at the line that shows the defect, or its exit status if it printed nothing" }
                    },
                    "required": ["command", "output"],
                    "additionalProperties": false
                },
                "reproduce": {
                    "type": "object",
                    "description": "How to see it again",
                    "properties": {
                        "setup": { "type": "string", "description": "What must be in place first, if anything" },
                        "command": { "type": "string", "description": "The smallest command that shows the defect, which may be the one that was run" }
                    },
                    "required": ["command"],
                    "additionalProperties": false
                },
                "expected": { "type": "string", "description": "What the command should have done" },
                "suspectedCause": { "type": "string", "description": "What you think causes it, if you have a guess. The issue shows it apart, as not verified" }
            },
            "required": ["observed", "reproduce", "expected"],
            "additionalProperties": false
        }),
        call: ToolFn::OnUnit(|scope, arguments| report(&crate::github(), scope, arguments)),
    }
}

fn report(gh: &Gh, scope: &ToolScope<'_>, arguments: &Value) -> Result<String, String> {
    let defect: Defect =
        serde_path_to_error::deserialize(arguments).map_err(|error| error.to_string())?;
    let defect = defect.check()?;
    filed_once(&gh.impatient(), scope, &defect)
        .map_err(|error| format!("cannot say that the defect is filed: {error:#}"))
}

fn filed_once(gh: &Gh, scope: &ToolScope<'_>, defect: &CheckedDefect) -> Result<String> {
    let root = scope.workspace;
    let repo = (crate::QUEUE.repository)(root).map_err(anyhow::Error::msg)?;
    let issues = Issues {
        gh,
        root,
        repo: &repo,
    };
    let lock = lane::state_dir_of(root)
        .with_context(|| {
            format!(
                "{} is no unit's work tree in a state directory",
                root.display()
            )
        })?
        .join(LOCK_FILE);
    let _one_at_a_time = File::create(&lock)
        .and_then(|file| file.lock().map(|()| file))
        .with_context(|| format!("cannot lock {}", lock.display()))?;
    let fingerprint = defect.fingerprint();
    let already = issues
        .filed_as(OPEN_ISSUES, |named| {
            (named == Named::Defect(&fingerprint)).then_some(())
        })?
        .into_iter()
        .next();
    let issue = match already {
        Some(((), issue)) => {
            issues.comment(&issue, &met_again_by(scope.unit), scope.unit.id)?;
            issue
        }
        None => {
            let rendered = defect.render();
            issues.propose(
                &rendered.title,
                &rendered.body,
                &[crate::DEFECT],
                scope.unit.id,
                Named::Defect(&fingerprint),
            )?
        }
    };
    Ok(issue.shown())
}

fn met_again_by(unit: &Unit) -> String {
    format!("Unit {} ({}) met this defect again.", unit.id, unit.title)
}

#[cfg(test)]
mod tests;
