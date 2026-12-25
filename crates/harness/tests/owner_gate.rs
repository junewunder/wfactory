#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::process::Command;

use wf::{Value, json};

const GATE: &str = "xtask_check";
const FOCUSED_JOBS: &str =
    "test, build, clippy, land_fifty, land_ten, land_thirty, rehearse_discard";

fn call(tool: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments},
    })
}

fn results(command: Command, asked: &[Value]) -> Vec<Value> {
    let output = support::told_each(command, asked);
    let results: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["result"].take())
        .collect();
    assert_eq!(results.len(), asked.len(), "{output:?}");
    results
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{result}"))
}

fn after_naming<'a>(tree: &Path, said: &'a str) -> &'a str {
    said.strip_prefix(&format!("About the work tree {}.\n", tree.display()))
        .unwrap_or_else(|| panic!("{said}"))
}

#[test]
fn an_owners_session_with_no_unit_is_offered_the_gate_as_a_check_and_never_as_a_job() {
    let world = support::World::new();
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let asked = [
        list,
        call("start_job", &json!({})),
        call("start_job", &json!({"name": GATE})),
    ];
    for command in [world.usual(&["mcp"]), world.trial(&["mcp"])] {
        let answers = results(command, &asked);
        let described = |tool: &str| {
            answers[0]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|offered| offered["name"] == tool)
                .unwrap_or_else(|| panic!("{tool} is not offered: {}", answers[0]))
                .to_string()
        };
        assert!(
            described("run_check").contains(&format!("Checks: {GATE}: `cargo xtask check`")),
            "{}",
            described("run_check")
        );
        assert!(
            !described("start_job").contains(GATE),
            "{}",
            described("start_job")
        );
        let names = text(&answers[1]);
        assert!(
            names.starts_with(&format!("start_job takes name, one of: {FOCUSED_JOBS}: ")),
            "{names}"
        );
        assert_eq!(answers[2]["isError"], true, "{}", answers[2]);
    }
    assert!(world.cargo_calls().is_empty(), "{:?}", world.cargo_calls());
}

#[test]
fn an_owners_session_with_no_unit_hears_the_gate_fail_then_pass_and_a_pass_is_not_run_again() {
    let world = support::World::new();
    let greeting = world.repo().join(support::EDITED);
    let gate = call("run_check", &json!({"check": GATE}));

    std::fs::write(&greeting, "").unwrap();
    let failed = results(world.usual(&["mcp"]), std::slice::from_ref(&gate));
    let said = after_naming(&world.repo(), text(&failed[0]));
    assert!(
        said.starts_with(&format!("the check {GATE} failed: exit 1."))
            && said.contains(support::GATE_FINDING),
        "{said}"
    );

    std::fs::write(&greeting, "hello\n").unwrap();
    let passed = results(world.usual(&["mcp"]), &[gate.clone(), gate]);
    let [first, again] = [&passed[0], &passed[1]].map(|it| after_naming(&world.repo(), text(it)));
    assert!(
        first.starts_with(&format!("the check {GATE} passed.")),
        "{first}"
    );
    assert!(
        again.contains("it already passed on exactly these files"),
        "{again}"
    );
    assert_eq!(world.cargo_calls(), ["xtask check", "xtask check"]);
}
