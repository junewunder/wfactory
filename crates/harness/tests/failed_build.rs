#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::process::Output;

use serde_json::Value;
use support::{World, git, has_a_running_lane, succeeds};
use test_services::command_in_world;

const COMPILES: &str = "fn main() { println!(\"the checkout's own code\"); }\n";
const DOES_NOT: &str = "fn main() { no_such_function(); }\n";

struct Edited {
    world: World,
}

impl Edited {
    fn with_an_older_build_and_an_open_run() -> Edited {
        let world = World::new();
        world.installs("cargo", &format!("exec '{}' \"$@\"", env!("CARGO")));
        let edited = Edited { world };
        let harness = edited.world.repo().join("crates/harness");
        std::fs::create_dir_all(harness.join("src")).unwrap();
        std::fs::write(
            harness.join("Cargo.toml"),
            "[package]\nname = \"harness\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[[bin]]\nname = \"wfactory\"\npath = \"src/main.rs\"\n\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(edited.world.repo().join(".gitignore"), "target\n").unwrap();
        edited.writes(DOES_NOT);
        git(&edited.world.repo(), &["add", "."]);
        git(&edited.world.repo(), &["commit", "-q", "-m", "a factory"]);
        let older = edited.older_build();
        std::fs::create_dir_all(older.parent().unwrap()).unwrap();
        let built = std::fs::read(env!("CARGO_BIN_EXE_wfactory")).unwrap();
        os::write_program(older, built).unwrap();
        let mut install = edited.world.usual(&["install"]);
        install.env("HOME", edited.world.at("home"));
        succeeds(install);
        let long_ago = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        has_a_running_lane(&edited.world.at("state"), long_ago);
        edited
    }

    fn older_build(&self) -> PathBuf {
        self.world.repo().join("target/release/wfactory")
    }

    fn writes(&self, main: &str) {
        std::fs::write(self.world.repo().join("crates/harness/src/main.rs"), main).unwrap();
    }

    fn types(&self, words: &[&str]) -> Output {
        let usual = self.world.usual(words);
        let mut typed = command_in_world(
            self.world.at("home/.local/bin/wfactory"),
            &self.world.at(""),
        );
        typed
            .args(words)
            .current_dir(self.world.repo())
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR");
        for (name, value) in usual.get_envs() {
            match value {
                Some(value) => typed.env(name, value),
                None => typed.env_remove(name),
            };
        }
        typed.output().unwrap()
    }

    fn run(&self) -> tracker::Run {
        let database = self.world.at("state").join(wf::DATABASE_FILE);
        let mut store = store::Store::open(&database, uuid::Uuid::from_u128(1)).unwrap();
        tracker::Runs::new(&mut store).open_run().unwrap().unwrap()
    }
}

fn said(output: &Output) -> (String, String) {
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    (text(&output.stdout), text(&output.stderr))
}

#[test]
fn while_the_checkout_does_not_compile_status_and_down_run_from_the_older_build_and_up_fails() {
    let edited = Edited::with_an_older_build_and_an_open_run();

    let status = edited.types(&["status", "--json"]);
    let (stdout, stderr) = said(&status);
    assert!(status.status.success(), "{stderr}");
    let shown: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(shown["lanes"][0]["lane"], "lane-1", "{shown:#}");
    let told: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("does not compile"))
        .collect();
    let version = succeeds(edited.world.usual(&["--version"]));
    let (version, _) = said(&version);
    let (before_the_schema, _) = version.split_once(" (store schema ").unwrap();
    let commit = before_the_schema.split_whitespace().next_back().unwrap();
    let [told] = told.as_slice() else {
        panic!("not said on one line: {stderr}");
    };
    assert!(told.ends_with(&format!("commit {commit}")), "{told}");
    let older = edited.older_build().canonicalize().unwrap();
    assert!(told.contains(older.to_str().unwrap()), "{told}");
    assert!(!stderr.contains("no_such_function"), "{stderr}");

    let before = edited.run();
    let up = edited.types(&["up", "--lanes", "3"]);
    let (stdout, stderr) = said(&up);
    assert_eq!(up.status.code(), Some(101), "{stderr}");
    assert_eq!(stdout, "");
    assert!(stderr.contains("no_such_function"), "{stderr}");
    assert!(!stderr.contains("older build"), "{stderr}");
    assert_eq!(edited.run(), before);
    assert!(!edited.world.at("state/run").exists());

    assert_eq!(before.until, None);
    let down = edited.types(&["down", "--now"]);
    let (_, stderr) = said(&down);
    assert!(down.status.success(), "{stderr}");
    assert!(stderr.contains("does not compile"), "{stderr}");
    assert!(edited.run().until.is_some());

    edited.writes(COMPILES);
    let own = edited.types(&["status", "--json"]);
    let (stdout, stderr) = said(&own);
    assert!(own.status.success(), "{stderr}");
    assert_eq!(stdout, "the checkout's own code\n");
    assert!(!stderr.contains("does not compile"), "{stderr}");
    assert!(!stderr.contains("older build"), "{stderr}");
}
