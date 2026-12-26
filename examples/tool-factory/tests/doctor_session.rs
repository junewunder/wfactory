#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const MANIFEST: &str = "examples/tool-factory/Cargo.toml";

fn checkout() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join(".config/wf")).unwrap();
    std::fs::write(
        root.join(".config/wf/machine.toml"),
        "job_runner = \"supervisor\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("examples/tool-factory")).unwrap();
    std::fs::write(root.join(MANIFEST), "").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", MANIFEST],
        &["commit", "-q", "-m", "first"],
    ] {
        let ran = Command::new("git")
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localhost",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }
    os::write_program(root.join("bin/cargo"), "#!/bin/sh\nexec sleep 60\n").unwrap();
    dir
}

fn factory(root: &Path) -> Command {
    let mut command = command_in_world(FACTORY, root);
    command
        .current_dir(root)
        .env("HOME", root)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("WF_ATTEMPT")
        .env_remove("WF_EFFECT")
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("bin").display()),
        )
        .env_remove("MCP_TIMEOUT");
    for name in wf::SET_BY_AN_AGENT_APP {
        command.env_remove(name);
    }
    command
}

#[test]
fn a_server_started_for_doctor_never_starts_the_job_that_updates_its_build() {
    let dir = checkout();
    let state = dir.path().join("probe");
    let mut server = factory(dir.path())
        .arg("mcp")
        .env("TOOL_FACTORY_BUILDS_ITSELF", "1")
        .env(os::DOCTOR_STATE_DIR, &state)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    for request in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
    ] {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let ran = server.wait_with_output().unwrap();
    assert!(
        ran.status.success() && String::from_utf8_lossy(&ran.stdout).contains("count_words"),
        "{ran:?}"
    );
    assert!(state.join("state.db").is_file());
    assert!(
        !state.join("own-build").exists(),
        "doctor must skip the build thread before it takes the lock or launches a job"
    );
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "builds behind flock and setsid, which macOS lacks"
)]
fn doctor_passes_over_a_build_that_cannot_open_the_store_and_tells_how_to_build_before_a_session() {
    let dir = checkout();
    let root = dir.path();
    std::fs::create_dir_all(root.join("target/release")).unwrap();
    std::os::unix::fs::symlink(FACTORY, root.join("target/release/tool-factory")).unwrap();
    let installed = factory(root).args(["mcp", "--install"]).output().unwrap();
    assert!(installed.status.success(), "{installed:?}");
    let path = root.join(".mcp.json");
    let mut entry: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let bin = root.join("bin");
    entry["mcpServers"]["wf"]["env"] = json!({
        "PATH":format!("{}:/usr/bin:/bin", bin.display()),
    });
    std::fs::write(path, entry.to_string()).unwrap();
    let state = root.join(".wf");
    let diagnose = || {
        let files = || ["state.db", "log.db"].map(|name| std::fs::read(state.join(name)).unwrap());
        let before = files();
        let ran = factory(root).args(["--json", "doctor"]).output().unwrap();
        let told: Value = serde_json::from_slice(&ran.stdout).unwrap_or_else(|_| panic!("{ran:?}"));
        assert!(
            files() == before,
            "keep the launcher's job list and the session out of the owner's state"
        );
        told["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|finding| finding["about"] == "session")
            .unwrap()
            .clone()
    };
    let working = diagnose();
    assert!(
        working["evidence"]
            .as_str()
            .unwrap()
            .contains("count_words"),
        "{working}"
    );
    rusqlite::Connection::open(state.join("state.db"))
        .unwrap()
        .pragma_update(None, "user_version", store::SCHEMA_VERSION + 1)
        .unwrap();
    let broken = diagnose();
    assert_eq!(broken["stands"], "broken", "{broken}");
    for part in ["no tools until", "doctor ended"] {
        assert!(
            broken["evidence"].as_str().unwrap().contains(part),
            "{broken}"
        );
    }
    let fix = broken["fix"]["by_hand"].as_str().unwrap();
    assert!(
        fix.contains(&format!(
            "cargo build --release --manifest-path {MANIFEST} --bin tool-factory"
        )),
        "{broken}"
    );
    assert!(!fix.contains("is being built"), "{broken}");
}
