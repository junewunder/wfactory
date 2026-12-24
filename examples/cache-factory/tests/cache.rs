#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_cache-factory");

struct Checkout {
    dir: tempfile::TempDir,
    root: PathBuf,
    state_dir: PathBuf,
}

impl Checkout {
    fn new() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("sources")).unwrap();
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        let state_dir = root.join(".wf");
        Checkout {
            dir,
            root,
            state_dir,
        }
    }

    fn command(&self, args: &[&str], slow_ms: u64) -> Command {
        let mut command = command_in_world(FACTORY, self.dir.path());
        command
            .arg("--json")
            .args(args)
            .current_dir(&self.root)
            .env("WF_STATE_DIR", &self.state_dir)
            .env("CACHE_FACTORY_SLOW_MS", slow_ms.to_string());
        command
    }

    fn got(&self, args: &[&str]) -> String {
        let output = self.command(args, 0).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        said["got"].as_str().unwrap().to_owned()
    }

    fn source(&self, name: &str, lines: usize) {
        std::fs::write(self.root.join("sources").join(name), "line\n".repeat(lines)).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.root.join(path)).unwrap()
    }
}

const COUNT: [&str; 5] = ["count", "--sources", "sources", "--out", "counts"];
const TOTAL: [&str; 5] = ["total", "--counts", "counts", "--out", "total"];

fn scratch_files(state_dir: &Path) -> usize {
    let scratch = state_dir.join("builds").join("scratch");
    std::fs::read_dir(&scratch)
        .map(|keys| {
            keys.map(|key| std::fs::read_dir(key.unwrap().path()).unwrap().count())
                .sum()
        })
        .unwrap_or(0)
}

#[test]
fn a_command_keeps_its_result_in_the_cache_and_a_later_one_keys_on_the_copy_it_reads() {
    let checkout = Checkout::new();
    checkout.source("a.rs", 3);
    checkout.source("b.rs", 5);
    assert_eq!(checkout.got(&COUNT), "built");
    assert_eq!(checkout.read("counts/b.rs"), "5");
    assert_eq!(checkout.got(&COUNT), "hit");
    assert_eq!(checkout.got(&TOTAL), "built");
    assert_eq!(checkout.read("total/total"), "8");
    assert_eq!(checkout.got(&TOTAL), "hit");
    checkout.source("b.rs", 7);
    assert_eq!(checkout.got(&COUNT), "built");
    assert_eq!(checkout.got(&TOTAL), "built");
    assert_eq!(checkout.read("total/total"), "10");
    std::fs::remove_file(checkout.root.join("sources").join("b.rs")).unwrap();
    assert_eq!(checkout.got(&COUNT), "built");
    assert!(!checkout.root.join("counts").join("b.rs").exists());
    assert_eq!(checkout.got(&TOTAL), "built");
    assert_eq!(checkout.read("total/total"), "3");
}

#[test]
fn a_count_killed_partway_leaves_its_finished_files_to_the_next_count() {
    let checkout = Checkout::new();
    for name in ["a.rs", "b.rs", "c.rs"] {
        checkout.source(name, 2);
    }
    let mut slow = checkout.command(&COUNT, 400).spawn().unwrap();
    while scratch_files(&checkout.state_dir) == 0 {
        std::thread::sleep(Duration::from_millis(20));
    }
    slow.kill().unwrap();
    slow.wait().unwrap();
    let left = scratch_files(&checkout.state_dir);
    assert!(
        (1..3).contains(&left),
        "{left} files left in the scratch folder"
    );
    assert_eq!(checkout.got(&COUNT), "built");
    assert_eq!(scratch_files(&checkout.state_dir), 0);
    assert_eq!(checkout.read("counts/c.rs"), "2");
    assert_eq!(checkout.got(&COUNT), "hit");
}
