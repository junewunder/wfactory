#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

fn toy(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_toy"))
        .args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("WF_STATE_DIR", home.join("state"))
        .env_remove("WF_UNIT")
        .env_remove("WF_ATTEMPT")
        .env_remove("WF_EFFECT")
        .output()
        .unwrap()
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn checkout(dir: &Path) {
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap()
            .success()
    );
    std::fs::create_dir_all(dir.join("examples/toy")).unwrap();
    std::fs::write(dir.join("examples/toy/Cargo.toml"), "").unwrap();
}

#[test]
fn install_puts_a_shim_naming_the_toys_manifest_and_binary_in_local_bin() {
    let home = tempfile::tempdir().unwrap();
    let installed = toy(home.path(), home.path(), &["install"]);
    assert!(installed.status.success(), "{}", said(&installed));
    assert!(
        said(&installed).contains("is not on your PATH"),
        "{}",
        said(&installed)
    );
    let shim = std::fs::read_to_string(home.path().join(".local/bin/toy")).unwrap();
    assert!(
        shim.contains(
            "exec cargo run -q --release --manifest-path \"$top/examples/toy/Cargo.toml\" --bin toy -- \"$@\""
        ),
        "{shim}"
    );
    let again = toy(home.path(), home.path(), &["install"]);
    assert!(said(&again).contains("nothing changed"), "{}", said(&again));
}

#[test]
fn status_names_mcp_install_until_it_has_written_the_wf_entry() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    checkout(&repo);
    let before = toy(&repo, home.path(), &["status"]);
    assert!(before.status.success(), "{}", said(&before));
    assert!(
        said(&before).starts_with("the repo has no .mcp.json, so sessions you start here may not get wf's tools: run `toy mcp --install`\n"),
        "{}",
        said(&before)
    );
    let installed = toy(&repo, home.path(), &["mcp", "--install"]);
    assert!(installed.status.success(), "{}", said(&installed));
    assert!(
        said(&installed).starts_with("added the wf server"),
        "{}",
        said(&installed)
    );
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(
        file["mcpServers"]["wf"],
        json!({"command": "cargo", "args": ["run", "-q", "--release", "--manifest-path", "examples/toy/Cargo.toml", "--bin", "toy", "--", "mcp"]})
    );
    let after = toy(&repo, home.path(), &["status"]);
    assert!(!said(&after).contains(".mcp.json"), "{}", said(&after));
    let unchanged = toy(&repo, home.path(), &["mcp", "--install"]);
    assert!(
        said(&unchanged).contains("nothing changed"),
        "{}",
        said(&unchanged)
    );
}

#[test]
fn status_outside_the_factorys_repo_says_nothing_of_mcp_json() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("world");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    let shown = toy(&repo, home.path(), &["status"]);
    assert!(shown.status.success(), "{}", said(&shown));
    assert!(!said(&shown).contains(".mcp.json"), "{}", said(&shown));
    let refused = toy(&repo, home.path(), &["mcp", "--install"]);
    assert!(!refused.status.success());
    assert!(
        said(&refused).contains("has no examples/toy/Cargo.toml"),
        "{}",
        said(&refused)
    );
}
