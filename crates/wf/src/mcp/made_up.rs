use lane::Submitter;
use serde_json::{Value, json};

use super::for_tests::{lane_session, owner_session, serving};
use super::harness_tool::{HarnessTool, Place};
use super::{HARNESS_TOOLS, INVALID_PARAMS, Served, Server};
use crate::tool_answer::Answer;

const TOOL: HarnessTool = HarnessTool {
    name: "made_up",
    says: "Say a word back.",
    lanes_sessions: true,
    owners_sessions: |_| false,
    place: |_| Place::AfterTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(_) => Some(json!({
            "name": "made_up",
            "description": "Say a word back.",
            "inputSchema": { "type": "object" }
        })),
        Served::Owner(_) => None,
    },
    call: |_, arguments| Answer::ok(format!("heard {}", arguments["word"])),
};

pub(super) fn asked(server: &mut Server<'_>, method: &str, params: Value) -> Value {
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let mut answer = Vec::new();
    server
        .serve([Ok(request.to_string())].into_iter(), &mut answer)
        .unwrap();
    serde_json::from_slice(&answer).unwrap()
}

fn listed(server: &mut Server<'_>) -> Vec<String> {
    asked(server, "tools/list", Value::Null)["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_tool_is_listed_offered_and_answered_by_its_entry_in_the_one_list() {
    let tools: Vec<HarnessTool> = HARNESS_TOOLS.iter().copied().chain([TOOL]).collect();
    let state = tempfile::tempdir().unwrap();
    let os = test_services::Scripted::new();
    let call = json!({ "name": "made_up", "arguments": { "word": "hello" } });

    let session = lane_session(Submitter::Session, Vec::new());
    let mut server = serving(session, state.path(), &os);
    server.harness_tools = &tools;
    assert_eq!(listed(&mut server).last().unwrap(), "made_up");
    assert_eq!(
        asked(&mut server, "tools/call", call.clone())["result"],
        json!({ "content": [{ "type": "text", "text": "heard \"hello\"" }], "isError": false })
    );

    let mut server = serving(owner_session(false), state.path(), &os);
    server.harness_tools = &tools;
    let offered = listed(&mut server);
    assert!(!offered.contains(&String::from("made_up")), "{offered:?}");
    assert_eq!(
        asked(&mut server, "tools/call", call)["error"],
        json!({
            "code": INVALID_PARAMS,
            "message": format!(
                "no tool named \"made_up\": this session's tools are {}",
                json!(offered)
            )
        })
    );
}
