#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use test_services::command_in_world;

const MANIFEST: &str = "examples/toy/Cargo.toml";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for repository in ["wf", "factory"] {
            let at = world.at(repository);
            std::fs::create_dir(&at).unwrap();
            git(&at, 0, &["init", "-q", "-b", "trunk"]);
        }
        let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("git"))
            .find(|git| git.is_file())
            .unwrap();
        std::fs::create_dir(world.at("bin")).unwrap();
        os::write_program(
            world.at("bin/git"),
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
                world.at("git-calls").display(),
                real.display()
            ),
        )
        .unwrap();
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn commits(&self, day: i64) -> String {
        let wf = self.at("wf");
        git(&wf, day, &["commit", "-q", "--allow-empty", "-m", "work"]);
        git(&wf, day, &["rev-parse", "HEAD"])
    }

    fn merges(&self, day: i64) -> String {
        let wf = self.at("wf");
        git(&wf, day, &["checkout", "-q", "-b", "change"]);
        self.commits(day);
        git(&wf, day, &["checkout", "-q", "trunk"]);
        git(&wf, day, &["merge", "-q", "--no-ff", "--no-edit", "change"]);
        git(&wf, day, &["branch", "-q", "-D", "change"]);
        git(&wf, day, &["rev-parse", "HEAD"])
    }

    fn builds_with(&self, wf: &str) -> String {
        let manifest = self.at("factory").join(MANIFEST);
        std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        let text = format!("[dependencies]\nwf = {wf}\n");
        std::fs::write(manifest, &text).unwrap();
        text
    }

    fn pins(&self, revision: &str) -> String {
        self.builds_with(&format!(
            "{{ git = \"file://{}\", rev = \"{revision}\" }}",
            self.at("wf").display()
        ))
    }

    fn says(&self, args: &[&str]) -> String {
        let mut path = vec![self.at("bin")];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let output = command_in_world(env!("CARGO_BIN_EXE_toy"), self.dir.path())
            .args(args)
            .current_dir(self.at("factory"))
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("TZ", "UTC")
            .env_remove(toy::SCOPES_ENV)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.says(&[&["--json"], args].concat())).unwrap()
    }

    fn git_calls_of_status(&self) -> (String, Vec<String>) {
        let calls = self.at("git-calls");
        std::fs::write(&calls, "").unwrap();
        let said = self.says(&["status"]);
        let mut called: Vec<String> = std::fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        called.sort();
        (said, called)
    }
}

fn git(dir: &Path, day: i64, args: &[&str]) -> String {
    let date = format!("@{} +0000", 1_767_225_600 + day * 86_400);
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_pin_three_merges_old_is_told_with_both_dates_and_status_repeats_it_asking_nothing() {
    let world = World::new();
    world.commits(0);
    let pinned = world.merges(1);
    world.merges(2);
    world.merges(3);
    let newest = world.merges(9);
    let manifest = world.pins(&pinned[..9]);
    let (before, calls_before) = world.git_calls_of_status();
    assert!(!before.contains("pinned wf"), "{before}");

    let said = world.says(&["update", "--check"]);
    for words in [
        "3 merges (6 commits) behind",
        &pinned[..12],
        &newest[..12],
        "2026-01-02",
        "2026-01-10",
    ] {
        assert!(said.contains(words), "{words}: {said}");
    }
    let answer = world.json(&["update", "--check"]);
    assert_eq!(answer["pinned"]["revision"], pinned, "{answer:#}");
    assert_eq!(answer["pinned"]["date"], "2026-01-02T00:00:00Z");
    assert_eq!(answer["newest"]["revision"], newest);
    assert_eq!(answer["newest"]["date"], "2026-01-10T00:00:00Z");
    assert_eq!(answer["stands"]["behind"]["merges"], 3);
    assert_eq!(
        std::fs::read_to_string(world.at("factory").join(MANIFEST)).unwrap(),
        manifest
    );

    std::fs::rename(world.at("wf"), world.at("wf-out-of-reach")).unwrap();
    let (status, calls) = world.git_calls_of_status();
    let lines: Vec<&str> = status
        .lines()
        .filter(|line| line.contains("pinned wf"))
        .collect();
    assert_eq!(lines.len(), 1, "{status}");
    assert!(
        lines[0].contains("3 merges") && lines[0].contains("checked less than a minute ago"),
        "{status}"
    );
    assert!(!calls.is_empty());
    assert_eq!(calls, calls_before);
    assert_eq!(
        world.json(&["status"])["wf_behind"]["stands"]["behind"]["merges"],
        3
    );

    world.pins(&newest);
    let moved = world.says(&["status"]);
    assert!(!moved.contains("pinned wf"), "{moved}");
}

#[test]
fn a_pin_on_the_newest_commit_is_told_as_that_and_status_says_nothing_of_it() {
    let world = World::new();
    world.pins(&world.commits(0));
    let answer = world.json(&["update", "--check"]);
    assert_eq!(answer["stands"], "newest", "{answer:#}");
    let status = world.says(&["status"]);
    assert!(!status.contains("pinned wf"), "{status}");
}

#[test]
fn a_pin_the_default_branch_no_longer_holds_is_told_as_that_and_not_as_nothing_behind() {
    let world = World::new();
    world.commits(0);
    let dropped = world.commits(1);
    let wf = world.at("wf");
    git(&wf, 1, &["branch", "-q", "elsewhere"]);
    git(&wf, 1, &["reset", "-q", "--hard", "HEAD~1"]);
    world.merges(2);
    world.pins(&dropped);
    let said = world.says(&["update", "--check"]);
    assert!(said.contains("is not on the default branch"), "{said}");
    let answer = world.json(&["update", "--check"]);
    assert_eq!(answer["stands"], "not_held", "{answer:#}");
    assert_eq!(answer["pinned"]["revision"], dropped);
    let status = world.says(&["status"]);
    assert!(status.contains("is not on the default branch"), "{status}");
}

#[test]
fn a_factory_that_builds_wf_from_its_own_tree_has_no_pin() {
    let world = World::new();
    world.builds_with("{ path = \"../../crates/wf\" }");
    let said = world.says(&["update", "--check"]);
    assert!(said.contains("there is no pin"), "{said}");
    assert_eq!(world.json(&["update", "--check"])["answer"], "no_pin");
    let status = world.says(&["status"]);
    assert!(!status.contains("pinned wf"), "{status}");
}
