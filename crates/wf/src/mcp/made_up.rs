use jiff::{SignedDuration, Timestamp};
use lane::{Submitter, VirtualClock};
use serde_json::{Value, json};

use super::for_tests::{lane_session, owner_session, serving};
use super::harness_tool::{Beside, HarnessTool, Place};
use super::{HARNESS_TOOLS, INVALID_PARAMS, Served, Server};
use crate::tool_answer::Answer;

const TOOL: HarnessTool = HarnessTool {
    name: "made_up",
    says: "Say a word back.",
    lanes_sessions: true,
    owners_sessions: |_| false,
    waits: false,
    beside: Beside::CallsThatWait,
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

#[test]
fn a_call_whose_thread_cannot_be_started_is_refused_and_the_server_ends() {
    let state = tempfile::tempdir().unwrap();
    let os = test_services::Scripted::new();
    let mut server = serving(owner_session(false), state.path(), &os);
    server.instructions_unheard = true;
    let calls = [1, 2].map(|id| {
        let params = json!({ "name": "past_answers", "arguments": { "words": "colour" } });
        let call = json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params });
        Ok(call.to_string())
    });
    let mut said = Vec::new();
    server
        .serve_in_threads(&mut calls.into_iter(), &mut said, || {
            std::thread::Builder::new().stack_size(1 << 62)
        })
        .unwrap();
    let said = String::from_utf8(said).unwrap();
    let replies: Vec<Value> = said
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 2, "{replies:?}");
    for (reply, id) in replies.iter().zip([1, 2]) {
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["isError"], true);
        let why = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(why.contains("Make the same call again"), "{why}");
    }
    assert!(server.instructions_unheard);
}

const REFUSING: HarnessTool = HarnessTool {
    name: "refusing",
    says: "Refuse.",
    lanes_sessions: true,
    owners_sessions: |_| true,
    waits: false,
    beside: Beside::CallsThatWait,
    place: |_| Place::AfterTheFactorys,
    offer: |_| Some(json!({ "name": "refusing", "inputSchema": { "type": "object" } })),
    call: |server, _| {
        server.clock.sleep(SignedDuration::from_millis(2_500));
        Answer::refused(String::from("no job 7\nThis session started none."))
    },
};

#[test]
fn a_call_is_logged_with_its_time_and_the_first_line_of_a_refusal_in_every_kind_of_session() {
    let clock = VirtualClock::new(Timestamp::UNIX_EPOCH);
    let state = tempfile::tempdir().unwrap();
    let os = test_services::Scripted::new();
    let log = state.path().join("log.db");
    let (layer, guard) =
        logdb::open(&log, String::from("fixture"), |error| panic!("{error}")).unwrap();
    test_log::captured_by(layer, || {
        for (session, tool) in [
            (lane_session(Submitter::Session, Vec::new()), REFUSING),
            (owner_session(false), REFUSING),
            (lane_session(Submitter::Session, Vec::new()), TOOL),
        ] {
            let mut server = serving(session, state.path(), &os);
            let tools = [tool];
            server.harness_tools = &tools;
            server.clock = &clock;
            let call = json!({ "name": tool.name, "arguments": { "word": "secretive" } });
            asked(&mut server, "tools/call", call);
        }
    });
    drop(guard);
    let called = logdb::Reader::open(&log, None)
        .unwrap()
        .events(&logdb::Filter {
            name: Some(String::from("tool.called")),
            limit: 10,
            ..logdb::Filter::default()
        })
        .unwrap();
    let logged: Vec<[&Value; 3]> = called
        .iter()
        .map(|row| ["owner_session", "took_ms", "why"].map(|field| &row.fields[field]))
        .collect();
    let (why, took) = (json!("no job 7"), json!(2_500));
    assert_eq!(logged[0], [&Value::Null, &took, &why]);
    assert!(logged[1][0].is_string(), "{logged:?}");
    assert_eq!(logged[1][1..], [&took, &why]);
    assert_eq!(logged[2], [&Value::Null, &json!(0), &Value::Null]);
    assert!(
        called
            .iter()
            .all(|row| !row.fields.to_string().contains("secretive")),
        "{called:?}"
    );
}
