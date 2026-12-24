use lane::{ASK_OWNER_TOOL, OwnerQuestion, Submitter};
use serde::Deserialize;
use serde_json::{Value, json};
use tracker::QuestionOption;

use super::harness_tool::{HarnessTool, Place};
use super::{NEEDS_A_UNIT, Served, Server};
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: ASK_OWNER_TOOL,
    says: "Ask the owner a question this work cannot go on without.",
    lanes_sessions: true,
    owners_sessions: |_| false,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(scope) => (scope.submitter == Submitter::Session).then(ask_owner_tool),
        Served::Owner(_) => None,
    },
    call: |server, arguments| server.ask_owner(arguments),
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskOwnerArgs {
    question: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    options: Vec<QuestionOption>,
    #[serde(default)]
    default: Option<String>,
}

impl Server<'_> {
    fn ask_owner(&mut self, arguments: Value) -> Answer {
        let shape = "ask_owner takes question, the question in one line; detail, what the owner needs to know; options, none or at least two of {key, label, changes}; and default, the key you would pick";
        let args: AskOwnerArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let Served::Lane(scope) = &self.session else {
            return Answer::refused(String::from(NEEDS_A_UNIT));
        };
        let asked = OwnerQuestion {
            question: args.question.trim().to_owned(),
            detail: args.detail,
            options: args.options,
            default: args.default,
        };
        match lane::ask_owner(
            &mut self.store,
            scope.unit.id,
            scope.attempt,
            scope.effect,
            &asked,
            self.clock.now(),
        ) {
            Ok(tracker::Asked::New(question)) => Answer::ok(format!(
                "asked the owner {} {:?}. Finish what does not depend on the answer, then submit needs: the harness keeps the work tree for when the answer comes.",
                question.reference(),
                question.title
            )),
            Ok(tracker::Asked::AlreadyOpen(question)) => Answer::ok(format!(
                "not asked again: {} {:?} already asks this and is still open, so this session waits on it too. Finish what does not depend on the answer, then submit needs.",
                question.reference(),
                question.title
            )),
            Err(error @ lane::Error::Tracker(_)) => Answer::refused(format!("{shape}: {error}")),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}

fn ask_owner_tool() -> Value {
    json!({
        "name": ASK_OWNER_TOOL,
        "description": "Ask the owner a question this work cannot go on without. Returns the question's id at once; the owner answers later. Then finish what does not depend on the answer and submit needs: the harness keeps the work tree for when the answer comes. A question whose title matches one already open is not asked twice: you get the open one's id.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "question": {
                    "type": "string",
                    "description": "The question, in one line the owner can answer without reading the code"
                },
                "detail": {
                    "type": "string",
                    "description": "What the owner needs to know to answer: what you found, and what each answer would mean for the work"
                },
                "options": {
                    "type": "array",
                    "description": "The choices, none or at least two; with none, the owner answers in words",
                    "items": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string", "description": "A short key in lowercase letters, digits and dashes" },
                            "label": { "type": "string", "description": "The choice in a few words" },
                            "changes": { "type": "string", "description": "What choosing it changes in the work" }
                        },
                        "required": ["key", "label", "changes"],
                        "additionalProperties": false
                    }
                },
                "default": {
                    "type": "string",
                    "description": "The key of the option you would pick"
                }
            },
            "required": ["question"],
            "additionalProperties": false
        }
    })
}
