#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use test_services::command_in_world;

const LONG_AGO_MICROS: i64 = 0;
const YEARS_FROM_NOW_MICROS: i64 = 4_000_000_000_000_000;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn log(&self) -> PathBuf {
        self.dir.path().join("state").join("log.db")
    }

    fn copied(&self, session: &str, at_micros: i64) {
        Connection::open(self.log())
            .unwrap()
            .execute(
                "INSERT INTO event (at, level, target, name, invocation, fields)
                 VALUES (?1, 'DEBUG', 'lane', 'owner_session.tool', 'fixture', ?2)",
                params![
                    at_micros,
                    json!({"holder": format!("claude-session-{session}"), "tool": "Bash", "input": "ls"})
                        .to_string()
                ],
            )
            .unwrap();
    }

    fn run(&self, args: &[&str]) -> String {
        let mut command: Command =
            command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.dir.path());
        let output = command
            .args(args)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn kept(&self) -> Value {
        serde_json::from_str(&self.run(&["facts", "kept", "--json"])).unwrap()
    }
}

#[test]
fn what_is_past_the_factorys_age_goes_when_its_scheduled_function_runs() {
    let world = World {
        dir: tempfile::tempdir().unwrap(),
    };
    std::fs::create_dir(world.dir.path().join("state")).unwrap();
    drop(logdb::open(&world.log(), "fixture".into(), |error| panic!("{error}")).unwrap());
    world.copied("old", LONG_AGO_MICROS);
    world.copied("new", YEARS_FROM_NOW_MICROS);
    let before = world.kept();
    assert_eq!(before["forget_after_seconds"], 30 * 24 * 60 * 60);
    assert_eq!(before["places"][0]["sessions"], 2);

    world.run(&["schedule", "run", "forget-old-sessions"]);

    let after = world.kept();
    assert_eq!(after["places"][0]["sessions"], 1);
    assert_eq!(after["forgotten_sessions"], 1);
}
