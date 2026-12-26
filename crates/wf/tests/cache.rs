#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use test_services::command_in_world;
use wf::{Cache, Entry};

fn wf(state_dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
fn cache_list_says_how_each_key_was_made_and_cache_why_names_what_changed_since_the_last_entry() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir(&state).unwrap();
    drop(store::Store::open(&state.join("state.db"), uuid::Uuid::now_v7()).unwrap());
    assert_eq!(
        stdout(&wf(&state, &["cache", "list"])),
        "the cache holds no entries\n"
    );
    let source = dir.path().join("lib.rs");
    std::fs::write(&source, "one").unwrap();
    let mut cache = Cache::open(&state).unwrap();
    let first = cache.key("summary").unwrap().file(&source).build().unwrap();
    let out = dir.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let Entry::Miss(writer) = cache.entry(&first).unwrap() else {
        panic!("a miss");
    };
    writer.commit(&out).unwrap();
    let second = cache
        .key("summary")
        .unwrap()
        .file(&source)
        .value("toolchain", "nightly")
        .build()
        .unwrap();
    let Entry::Miss(_writer) = cache.entry(&second).unwrap() else {
        panic!("a miss");
    };
    let listed = stdout(&wf(&state, &["cache", "list"]));
    assert!(
        listed.contains(&format!(
            "{}  summary  published, last used",
            &first.hex()[..12]
        )) && listed.contains("all of its key hashed by wf")
            && listed.contains(&format!("{}  summary  building", &second.hex()[..12]))
            && listed.contains("part of its key stated by its caller"),
        "{listed}"
    );
    let why = stdout(&wf(&state, &["cache", "why", "summary"]));
    assert!(
        why.starts_with(&format!(
            "the newest key named summary, {} (building), differs from {}",
            &second.hex()[..12],
            &first.hex()[..12]
        )) && why.contains("  added: value toolchain (\"nightly\")\n"),
        "{why}"
    );
    let unknown = wf(&state, &["cache", "why", "nothing"]);
    assert!(!unknown.status.success());
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("wf cache list shows the names"),
        "{}",
        String::from_utf8_lossy(&unknown.stderr)
    );
}
