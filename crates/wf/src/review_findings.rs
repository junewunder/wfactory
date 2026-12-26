use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use lane::{
    ClaimKind, FINDINGS_TOOL, FindingClaim, ReviewFinding, SETTLE_FINDING, findings_in_words,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::mcp::{Beside, HarnessTool, Place, Served, Server};
use crate::output::{Output, Render};
use crate::tool_answer::Answer;

pub(crate) const TOOL: HarnessTool = HarnessTool {
    name: FINDINGS_TOOL,
    says: "List what reviews of this branch found and nobody settled yet, and say which of it you fixed or dispute.",
    lanes_sessions: false,
    owners_sessions: |owners| owners.offers_reviews,
    waits: false,
    beside: Beside::CallsThatWait,
    place: |_| Place::AfterTheFactorys,
    offer: |server| match (&server.session, &server.reviewing) {
        (Served::Owner(_), Some(_)) => Some(tool()),
        _ => None,
    },
    call: |server, arguments| server.review_findings(arguments),
};

const SHAPE: &str = "review_findings takes claims, a list, each with number, the finding's; claim, fixed or disputed; and reason, a sentence";

#[derive(Debug, clap::Args)]
pub struct SettleFindingArgs {
    #[arg(
        value_name = "NUMBER",
        help = "The finding's number, as review-findings lists it"
    )]
    pub finding: i64,
    #[arg(
        value_name = "SENTENCE",
        required = true,
        num_args = 1..,
        help = "Why it is settled, in a sentence kept with it"
    )]
    pub reason: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindingsArgs {
    #[serde(default)]
    claims: Vec<FindingClaim>,
}

fn tool() -> Value {
    json!({
        "name": FINDINGS_TOOL,
        "description": "List what reviews of this branch found and nobody settled yet, and say which of it you fixed or dispute. The findings are kept for this branch in this work tree, whichever session asked for the review. Left without claims, it only lists them. A claim settles nothing: the next review that ask_review starts gets every finding listed here with your reason, and it or a person settles it. Claim each one before you ask for that review.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "claims": {
                    "type": "array",
                    "description": "What you say of findings, each by its number",
                    "items": {
                        "type": "object",
                        "properties": {
                            "number": {
                                "type": "integer",
                                "description": "The finding's number"
                            },
                            "claim": {
                                "type": "string",
                                "enum": ClaimKind::ALL.map(ClaimKind::name),
                                "description": "fixed: the files hold the fix now. disputed: it is wrong, or should stay as it is"
                            },
                            "reason": {
                                "type": "string",
                                "description": "What fixed it, or why you dispute it, in a sentence the reviewer reads"
                            }
                        },
                        "required": ["number", "claim", "reason"],
                        "additionalProperties": false
                    }
                }
            },
            "additionalProperties": false
        }
    })
}

#[derive(Serialize)]
pub(crate) struct NotSettled {
    findings: Vec<ReviewFinding>,
}

impl Render for NotSettled {
    fn human(&self) -> String {
        match self.findings.is_empty() {
            true => String::from(
                "No review left a finding to settle on this branch in this work tree.\n",
            ),
            false => format!(
                "Not settled on this branch in this work tree:\n{}\n",
                findings_in_words(&self.findings)
            ),
        }
    }
}

#[derive(Serialize)]
struct Settled(ReviewFinding);

impl Render for Settled {
    fn human(&self) -> String {
        format!("Settled:\n{}\n", self.0.in_words())
    }
}

pub(crate) fn list(
    scope: &lane::OwnerScope,
    store: &store::Store,
    out: Output,
) -> anyhow::Result<ExitCode> {
    out.show(&NotSettled {
        findings: scope.review_findings(store)?,
    })?;
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn settle(
    args: &SettleFindingArgs,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let mut store = crate::commands::open_store(state_dir, now)?;
    let settled = lane::settle_finding(&mut store, args.finding, &args.reason.join(" "), now)?;
    out.show(&Settled(settled))?;
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn after_a_review(review: i64, findings: &[ReviewFinding]) -> String {
    let (settled, left): (Vec<&ReviewFinding>, Vec<&ReviewFinding>) =
        findings.iter().partition(|finding| finding.is_settled());
    let mut parts = Vec::new();
    if !left.is_empty() {
        parts.push(format!(
            "Not settled on this branch:\n{}\n\nOnce you have fixed one, or if you dispute it, say so with {FINDINGS_TOOL}, by its number and with your reason. The next review reads that and settles the finding or leaves it open. A person can settle one with the factory's command {SETTLE_FINDING}.",
            findings_in_words(left)
        ));
    }
    if !settled.is_empty() {
        parts.push(format!(
            "Settled by review {review}:\n{}",
            findings_in_words(settled)
        ));
    }
    parts.join("\n\n")
}

impl Server<'_> {
    pub(crate) fn review_findings(&mut self, arguments: Value) -> Answer {
        if let Err(refused) = self.holds_no_unit(FINDINGS_TOOL) {
            return refused;
        }
        let args: FindingsArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{SHAPE}: {error}")),
        };
        let Served::Owner(owner) = &self.session else {
            return Answer::refused(format!("{FINDINGS_TOOL} is for a session with no unit"));
        };
        let listed = owner
            .scope
            .claim_findings(&mut self.store, &args.claims, self.clock.now())
            .and_then(|()| owner.scope.review_findings(&self.store));
        match listed {
            Ok(findings) => Answer::ok(NotSettled { findings }.human()),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}
