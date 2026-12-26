use serde_json::{Value, json};
use wf::SignedDuration;

use super::{Mcp, Session, jobs, shell_job};

const WITH_JOBS: i64 = 3;

fn until_released(name: &str) -> wf::Run {
    let script = format!(
        "job={name}; {}; echo {name} is over",
        test_services::wait_in_sh!(until r#"[ -f "release-$job" ]"#, "the test to release the job")
    );
    shell_job(name, &script, SignedDuration::from_secs(45))
}

fn with_jobs_that_wait_to_be_released(names: &[&str]) -> (Session, Mcp, Vec<i64>) {
    let session = Session::with_stand_in_services();
    let may_start = names.iter().map(|name| until_released(name)).collect();
    session.open_step_starting(WITH_JOBS, may_start);
    let mut mcp = session.mcp(WITH_JOBS);
    for name in names {
        let (refused, started) = mcp.call("start_job", json!({"name": name}));
        assert!(!refused, "{started}");
    }
    let ids = jobs(&session.state_dir)
        .iter()
        .map(|job| job["id"].as_i64().unwrap())
        .collect();
    (session, mcp, ids)
}

impl Session {
    fn release(&self, name: &str) {
        std::fs::write(self.work_tree.join(format!("release-{name}")), "").unwrap();
    }

    fn state_of_job(&self, id: i64) -> Value {
        let all = jobs(&self.state_dir);
        all.iter().find(|job| job["id"] == id).unwrap()["state"].clone()
    }
}

impl Mcp {
    fn sends_call(&mut self, tool: &str, arguments: Value) -> i64 {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {"name": tool, "arguments": arguments},
        }));
        id
    }

    fn waits_for(&mut self, job: i64) -> i64 {
        self.sends_call("job", json!({"id": job, "wait_seconds": 60}))
    }

    fn hears_answer_to(&mut self, id: i64) -> String {
        let reply = self.hears();
        assert_eq!(reply["id"], id, "{reply}");
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn is_answered_a_search(&mut self) {
        let search = self.sends_call("past_answers", json!({"words": "colour"}));
        self.hears_answer_to(search);
    }
}

#[test]
fn a_cancelled_wait_gets_no_reply_and_the_next_call_is_answered_at_once_while_the_job_runs_on() {
    let (session, mut mcp, ids) = with_jobs_that_wait_to_be_released(&["long"]);
    let wait = mcp.waits_for(ids[0]);
    mcp.is_answered_a_search();
    mcp.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": wait, "reason": "the person pressed Escape"},
    }));
    mcp.is_answered_a_search();
    assert_eq!(session.state_of_job(ids[0]), "running");
    let (refused, looked) = mcp.call("job", json!({"id": ids[0], "wait_seconds": 0}));
    assert!(!refused, "{looked}");
    assert!(looked.contains("is still running"), "{looked}");
    mcp.end_session();
    assert_eq!(
        session.state_of_job(ids[0]),
        "running",
        "the server ended without waiting for the job, since nobody waits for it any more"
    );
    let called = session.logged("tool.called");
    let waits: Vec<&Value> = called.iter().filter(|call| call["tool"] == "job").collect();
    assert_eq!(waits.len(), 2, "{waits:?}");
    let cancelled = called.iter().filter(|call| call["cancelled"] == true);
    let tools: Vec<&Value> = cancelled.map(|call| &call["tool"]).collect();
    assert_eq!(tools, ["job"], "{called:?}");
}

#[test]
fn a_call_made_during_a_wait_is_answered_first_and_the_wait_when_its_job_ends() {
    let (session, mut mcp, ids) = with_jobs_that_wait_to_be_released(&["long"]);
    let wait = mcp.waits_for(ids[0]);
    mcp.is_answered_a_search();
    let count = mcp.sends_call("count_lines", json!({"path": "notes.txt"}));
    mcp.hears_answer_to(count);
    session.release("long");
    let ended = mcp.hears_answer_to(wait);
    assert!(ended.contains("succeeded (exit 0)"), "{ended}");
    assert!(ended.ends_with("long is over\n"), "{ended}");
    mcp.end_session();
}

#[test]
fn two_waits_for_two_jobs_are_each_answered_when_their_own_job_ends() {
    let (session, mut mcp, ids) = with_jobs_that_wait_to_be_released(&["first", "second"]);
    let first = mcp.waits_for(ids[0]);
    let second = mcp.waits_for(ids[1]);
    session.release("second");
    let ended = mcp.hears_answer_to(second);
    assert!(ended.ends_with("second is over\n"), "{ended}");
    assert_eq!(session.state_of_job(ids[0]), "running");
    session.release("first");
    let ended = mcp.hears_answer_to(first);
    assert!(ended.ends_with("first is over\n"), "{ended}");
    mcp.end_session();
}

#[test]
fn a_submit_made_during_a_wait_is_recorded_after_the_wait_has_answered() {
    let (session, mut mcp, ids) = with_jobs_that_wait_to_be_released(&["long"]);
    let wait = mcp.waits_for(ids[0]);
    mcp.is_answered_a_search();
    let submit = mcp.sends_call(
        "submit",
        json!({"outcome": "waits", "report": "I will read it", "job": ids[0]}),
    );
    let told = mcp.hears_answer_to(wait);
    assert!(told.contains("is still running"), "{told}");
    let recorded = mcp.hears_answer_to(submit);
    assert!(recorded.starts_with("recorded waits"), "{recorded}");
    assert_eq!(session.state_of_job(ids[0]), "running");
    assert!(session.submission(WITH_JOBS).is_some());
    mcp.end_session();
}

#[test]
fn a_lanes_server_whose_input_closes_during_a_wait_answers_it_and_ends() {
    let (session, mut mcp, ids) = with_jobs_that_wait_to_be_released(&["long"]);
    let wait = mcp.waits_for(ids[0]);
    drop(mcp.stdin.take());
    session.release("long");
    let ended = mcp.hears_answer_to(wait);
    assert!(ended.ends_with("long is over\n"), "{ended}");
    mcp.end_session();
}
