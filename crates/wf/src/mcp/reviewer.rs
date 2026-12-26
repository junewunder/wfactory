use std::io::Write;

use lane::{Clock, FindingAnswer, FindingStands, FoundInReview, HandedIn, SUBMIT_TOOL};
use serde::Deserialize;
use serde_json::{Value, json};
use store::Store;

use super::{
    INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR, RpcError, error_reply,
    protocol_version, send,
};
use crate::asked_review::REVIEW_RECORDED;

const SHAPE: &str = "submit takes outcome, one of pass or fix; report, what you checked, for pass only; findings, for fix only: a list, each with file and finding, one sentence; and answers, one for each earlier finding the prompt lists, each with number, answer (settled or still_open) and reason";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitArgs {
    outcome: String,
    #[serde(default)]
    report: Option<String>,
    #[serde(default)]
    findings: Vec<FoundInReview>,
    #[serde(default)]
    answers: Vec<FindingAnswer>,
}

fn submit_tool() -> Value {
    json!({
        "name": SUBMIT_TOOL,
        "description": "End this review: record its verdict, then stop. Call it once, as your last action: once it is called the review is over. A review only reads: if the work tree was changed, the review counts for nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "outcome": {
                    "type": "string",
                    "enum": ["pass", "fix"],
                    "description": "pass: the work is right as it is. fix: it needs changes before it lands, or an earlier finding is still open."
                },
                "report": {
                    "type": "string",
                    "description": "For pass only: what you checked"
                },
                "findings": {
                    "type": "array",
                    "description": "For fix only: each new finding by itself",
                    "items": {
                        "type": "object",
                        "properties": {
                            "file": {
                                "type": "string",
                                "description": "The file it is in, from the top of the repository"
                            },
                            "finding": {
                                "type": "string",
                                "description": "What is wrong and why, in one sentence"
                            }
                        },
                        "required": ["file", "finding"],
                        "additionalProperties": false
                    }
                },
                "answers": {
                    "type": "array",
                    "description": "One answer for each earlier finding the prompt lists as not settled. Without all of them there is no verdict",
                    "items": {
                        "type": "object",
                        "properties": {
                            "number": {
                                "type": "integer",
                                "description": "The finding's number"
                            },
                            "answer": {
                                "type": "string",
                                "enum": FindingStands::ALL.map(FindingStands::name),
                                "description": "settled: it is fixed, or it was wrong. still_open: it is neither, so the outcome is fix"
                            },
                            "reason": {
                                "type": "string",
                                "description": "Why, in one sentence"
                            }
                        },
                        "required": ["number", "answer", "reason"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["outcome"],
            "additionalProperties": false
        }
    })
}

fn handed_in(arguments: Value) -> Result<HandedIn, String> {
    let args: SubmitArgs =
        serde_json::from_value(arguments).map_err(|error| format!("{SHAPE}: {error}"))?;
    match (args.outcome.as_str(), args.report) {
        ("pass", Some(report)) if args.findings.is_empty() => Ok(HandedIn::Pass {
            report,
            answers: args.answers,
        }),
        ("fix", None) => Ok(HandedIn::Fix {
            findings: args.findings,
            answers: args.answers,
        }),
        (outcome, _) => Err(format!(
            "{SHAPE}: these arguments do not fit outcome {outcome:?}"
        )),
    }
}

pub struct ReviewerServer<'a> {
    pub factory: &'a str,
    pub review: i64,
    pub store: Store,
    pub clock: &'a dyn Clock,
}

impl ReviewerServer<'_> {
    pub fn serve(
        &mut self,
        input: impl Iterator<Item = std::io::Result<String>>,
        mut output: impl Write,
    ) -> anyhow::Result<()> {
        for line in input {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(message) => self.answer(&message),
                Err(error) => Some(error_reply(
                    Value::Null,
                    RpcError {
                        code: PARSE_ERROR,
                        message: format!("not JSON: {error}"),
                    },
                )),
            };
            if let Some(reply) = reply {
                send(&mut output, &reply)?;
            }
        }
        Ok(())
    }

    fn answer(&mut self, message: &Value) -> Option<Value> {
        let id = message.get("id").cloned()?;
        let params = &message["params"];
        let result = match message.get("method").and_then(Value::as_str) {
            Some("initialize") => Ok(json!({
                "protocolVersion": protocol_version(params),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": self.factory, "version": env!("CARGO_PKG_VERSION") },
                "instructions": format!("You review a change and only read it. End the review by calling {SUBMIT_TOOL} once."),
            })),
            Some("ping") => Ok(json!({})),
            Some("tools/list") => Ok(json!({ "tools": [submit_tool()] })),
            Some("tools/call") if params["name"] == SUBMIT_TOOL => {
                Ok(self.submit(params["arguments"].clone()))
            }
            Some("tools/call") => Err(RpcError {
                code: INVALID_PARAMS,
                message: format!(
                    "no tool named {}: a reviewer has one tool, {SUBMIT_TOOL}",
                    params["name"]
                ),
            }),
            Some(other) => Err(RpcError {
                code: METHOD_NOT_FOUND,
                message: format!(
                    "no method {other}: this server answers initialize, ping, tools/list and tools/call"
                ),
            }),
            None => Err(RpcError {
                code: INVALID_REQUEST,
                message: String::from("a request needs a method"),
            }),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => error_reply(id, error),
        })
    }

    fn submit(&mut self, arguments: Value) -> Value {
        let recorded = handed_in(arguments).and_then(|handed_in| {
            lane::hand_in_review(&mut self.store, self.review, handed_in, self.clock.now())
                .map_err(|error| error.to_string())
        });
        let refused = recorded.is_err();
        let text = recorded
            .err()
            .unwrap_or_else(|| String::from(REVIEW_RECORDED));
        json!({ "content": [{ "type": "text", "text": text }], "isError": refused })
    }
}
