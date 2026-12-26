use std::io::Write;

use lane::{Clock, HandedIn, SUBMIT_TOOL};
use serde_json::{Value, json};
use store::Store;

use super::submit::{review_handed_in, review_submit_tool};
use super::{
    INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR, RpcError, error_reply,
    protocol_version, send,
};
use crate::asked_review::REVIEW_RECORDED;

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
            Some("tools/list") => Ok(json!({ "tools": [review_submit_tool(false)] })),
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
        let recorded = review_handed_in(arguments).and_then(|handed_in: HandedIn| {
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
