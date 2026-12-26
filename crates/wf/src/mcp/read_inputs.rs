use lane::{READ_INPUTS_TOOL, SessionScope};
use serde_json::{Value, json};

use super::harness_tool::{Beside, HarnessTool, Place};
use super::{Served, Server};
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: READ_INPUTS_TOOL,
    says: "Return every input the harness gathered for this unit before the session started, in one call.",
    lanes_sessions: true,
    owners_sessions: |owners| owners.takes_units,
    waits: false,
    beside: Beside::AnyCall,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(scope) => {
            (!scope.ask.read_first.is_empty()).then(|| lanes_read_inputs_tool(scope))
        }
        Served::Owner(owner) => owner.taking.is_some().then(taking_read_inputs_tool),
    },
    call: |server, _| server.read_inputs(),
};

impl Server<'_> {
    fn read_inputs(&mut self) -> Answer {
        let scope = match self.unit_scope() {
            Ok(scope) => scope,
            Err(text) => return Answer::refused(format!("read_inputs {text}")),
        };
        let mut answer = Answer::ok(String::new());
        for gathered in &scope.ask.read_first {
            let relative = gathered.relative_path();
            let path = scope.workspace.join(&relative);
            if gathered.is_picture() {
                let told = format!(
                    "A picture, which this tool cannot show: open {} with the tool that reads files, and look at it.\n",
                    path.display()
                );
                answer.push_input(&relative.display().to_string(), &told, path);
                continue;
            }
            match std::fs::read_to_string(&path) {
                Ok(content) => {
                    answer.push_input(&relative.display().to_string(), &content, path);
                }
                Err(error) => {
                    return Answer::refused(format!("cannot read {}: {error}", path.display()));
                }
            }
        }
        answer
    }
}

fn lanes_read_inputs_tool(scope: &SessionScope) -> Value {
    let names: Vec<String> = scope
        .ask
        .read_first
        .iter()
        .map(|gathered| gathered.relative_path().display().to_string())
        .collect();
    json!({
        "name": READ_INPUTS_TOOL,
        "description": format!(
            "Return every input the harness gathered for this unit before the session started, in one call: {}.",
            names.join(", ")
        ),
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    })
}

fn taking_read_inputs_tool() -> Value {
    json!({
        "name": READ_INPUTS_TOOL,
        "description": "Return every input the program gathered for the unit this session took, in one call, when its prompt names inputs to read.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    })
}
