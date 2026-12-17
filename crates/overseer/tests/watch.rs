#![allow(clippy::unwrap_used)]
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn run(dir: &Path, args: &[&str]) {
    let out = Command::new(env!("CARGO_BIN_EXE_overseer"))
        .arg(dir)
        .args(args)
        .current_dir(dir)
        .env("PATH", format!("{}:/bin:/usr/bin", dir.display()))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn journal(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join("journal.json")).unwrap()).unwrap()
}

fn setup() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("plan.json"),json!({"objective":"recover","calls":4,"factories":{"test":{"command":["./factory"],"run":7,"requeue":[9]}}}).to_string()).unwrap();
    os::write_program(
        dir.join("factory"),
        r#"#!/bin/sh
case "$1" in
status) cat status ;;
tracker) echo "$@" >> actions ;;
*) exit 2 ;;
esac
"#,
    )
    .unwrap();
    os::write_program(
        dir.join("claude"),
        r#"#!/bin/sh
cat > prompt
echo "$@" >> calls
case "$(wc -l < calls)" in
1) echo '{"update":"investigate","consult":"how to recover?"}' ;;
2) echo 'the resource is available again' ;;
3) echo '{"update":"retry","choice":0}' ;;
*) echo '{"update":"waiting for approval"}' ;;
esac
"#,
    )
    .unwrap();
    tmp
}

#[test]
fn a_restart_verifies_instead_of_dispatching_again() {
    let tmp = setup();
    let dir = tmp.path();
    let mut status =
        json!({"run":{"id":7},"needs_the_owner":{"stuck":[{"unit":9,"since":"then"}]},"lanes":[]});
    fs::write(dir.join("status"), status.to_string()).unwrap();
    run(dir, &["--once"]);
    run(dir, &["--once"]);
    assert_eq!(journal(dir)["calls"], 3);
    assert_eq!(journal(dir)["incidents"]["test"], "verifying");
    assert_eq!(
        fs::read_to_string(dir.join("actions")).unwrap(),
        "tracker requeue 9 --note=overseer\n"
    );
    let calls = fs::read_to_string(dir.join("calls")).unwrap();
    assert!(calls.lines().nth(1).unwrap().contains("--model opus"));
    status["needs_the_owner"]["stuck"] = json!([]);
    status["lanes"] = json!([{"running":true,"unit":9}]);
    fs::write(dir.join("status"), status.to_string()).unwrap();
    run(dir, &["--once"]);
    assert_eq!(journal(dir)["incidents"], json!({}));
    assert_eq!(journal(dir)["calls"], 3);
}

#[test]
fn blocked_work_costs_no_calls_and_an_owner_check_in_is_separate_from_intervention() {
    let tmp = setup();
    let dir = tmp.path();
    let status = json!({"run":{"id":7},"needs_the_owner":{},"lanes":[{"running":true}],"counts":{"queued":1},"waits":{"needs":[{"unit":5,"on":["4"]}]}});
    fs::write(dir.join("status"), status.to_string()).unwrap();
    run(dir, &["--once"]);
    assert_eq!(journal(dir)["calls"], 0);
    assert_eq!(journal(dir)["idle"], json!({}));
    run(dir, &["--say", "status"]);
    run(dir, &["--once"]);
    assert_eq!(journal(dir)["interventions"], 0);
    assert!(!dir.join("actions").exists());
    run(dir, &["--say", "I had to fix this", "--intervened"]);
    run(dir, &["--once"]);
    run(dir, &["--once"]);
    assert_eq!(journal(dir)["calls"], 4);
    assert_eq!(journal(dir)["interventions"], 1);
}
