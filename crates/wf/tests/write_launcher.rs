#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

use serde_json::{Value, json};
use test_services::command_in_world;

#[test]
fn plain_wf_writes_the_launcher_at_the_top_from_a_releases_checksums_and_leaves_nothing_else() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(made.success());
    let checksum = "0a".repeat(32);
    let sums = temp.path().join("SHA256SUMS");
    let listed = format!("{checksum}  wf-9.8.7-aarch64-unknown-linux-musl.tar.gz\n");
    std::fs::write(&sums, listed).unwrap();
    let written = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), temp.path())
        .args(["--json", "write-launcher"])
        .arg(&sums)
        .current_dir(repo.join("sub"))
        .env_remove("WF_STATE_DIR")
        .output()
        .unwrap();
    assert!(written.status.success(), "{written:?}");
    let launcher = repo.canonicalize().unwrap().join("wf.sh");
    assert_eq!(
        serde_json::from_slice::<Value>(&written.stdout).unwrap(),
        json!({
            "path": launcher,
            "done": "added",
            "version": "9.8.7",
            "systems": ["aarch64-unknown-linux-musl"],
        })
    );
    let script = std::fs::read_to_string(&launcher).unwrap();
    for held in [
        "version=9.8.7",
        "releases='https://github.com/junewunder/wfactory/releases/download'",
        &format!("  aarch64-unknown-linux-musl) echo {checksum} ;;"),
    ] {
        assert!(script.lines().any(|line| line == held), "{held}: {script}");
    }
    let mut left: Vec<_> = std::fs::read_dir(&repo)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    left.sort();
    assert_eq!(left, [".git", "sub", "wf.sh"]);
}
