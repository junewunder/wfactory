#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use wf::{Value, json};

const GIVEN: &str = include_str!("support/ground_rules.txt");

#[test]
fn an_owners_session_is_told_the_ground_rules_apart_from_wfs_lines_in_the_usual_factory_and_in_a_trial()
 {
    let world = support::World::new();
    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"},
        },
    });
    for command in [world.usual(&["mcp"]), world.trial(&["mcp"])] {
        let output = support::told(command, &initialize);
        let said = String::from_utf8_lossy(&output.stdout);
        let reply: Value = serde_json::from_str(said.lines().next().unwrap_or_default())
            .unwrap_or_else(|error| panic!("{error}: {output:?}"));
        let instructions = reply["result"]["instructions"].as_str().unwrap();
        assert!(
            instructions.contains(&format!("\n\n{GIVEN}\n\n")),
            "{instructions}"
        );
    }
}

#[test]
fn what_this_repositorys_sessions_are_told_fits_what_an_agent_app_shows() {
    let world = support::World::new();
    let manifest = world.repo().join("crates/harness/Cargo.toml");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, "").unwrap();
    support::succeeds(world.usual(&["mcp", "--install"]));
}
