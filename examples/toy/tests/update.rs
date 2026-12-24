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

const NEVER_BY_STATUS: [&str; 6] = ["fetch", "pull", "clone", "ls-remote", "remote", "push"];

struct Running {
    world: World,
    build: os::Build,
}

impl Running {
    fn on(revision: &str, world: World) -> Running {
        let running = Running {
            world,
            build: os::Build::of_file(Path::new(env!("CARGO_BIN_EXE_toy"))).unwrap(),
        };
        running.world.says(&["status"]);
        let mut store = store::Store::open(
            &running.world.state_dir().join("state.db"),
            uuid::Uuid::from_u128(1),
        )
        .unwrap();
        let now = jiff::Timestamp::UNIX_EPOCH;
        let mut runs = tracker::Runs::new(&mut store);
        let up = tracker::Up {
            lanes: Some(1),
            ..tracker::Up::default()
        };
        let run = runs.up(&up, now).unwrap().run;
        runs.move_to_build(&run, &running.build, || now).unwrap();
        running.copy_is_built_from(revision);
        running
    }

    fn copy_is_built_from(&self, revision: &str) {
        let copies = self.world.state_dir().join("run");
        os::write_program(
            copies.join(self.build.hex()).join("toy"),
            format!("#!/bin/sh\necho 'toy wfactory {revision} (store schema 7)'\n"),
        )
        .unwrap();
    }

    fn told(&self) -> (Value, String) {
        let (text, called) = self.world.git_calls_of_status();
        for call in called {
            let verb = call.split(' ').next().unwrap();
            assert!(!NEVER_BY_STATUS.contains(&verb), "git {call}");
        }
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| line.contains("the open run is"))
            .collect();
        assert!(lines.len() <= 1, "{text}");
        let json = self.world.json(&["status"]);
        assert!(
            !self.world.at("cargo-calls").exists(),
            "status built something"
        );
        (json, lines.concat())
    }

    fn is_told_nothing(&self) {
        let (json, line) = self.told();
        assert_eq!(json.get("branch_asks_for"), None, "{json:#}");
        assert_eq!(line, "");
    }

    fn cannot_tell(&self, because: &str) {
        let (json, line) = self.told();
        assert_eq!(json["branch_asks_for"]["answer"], "cannot_tell", "{line}");
        assert!(
            line.starts_with("cannot tell") && line.contains(because),
            "{because}: {line}"
        );
    }
}

impl World {
    fn state_dir(&self) -> PathBuf {
        self.at("factory/.wf")
    }

    fn factory_commits(&self, day: i64) -> String {
        let factory = self.at("factory");
        git(&factory, day, &["add", "-A", "--", ".", ":(exclude).wf"]);
        git(
            &factory,
            day,
            &["commit", "-q", "--allow-empty", "-m", "work"],
        );
        git(&factory, day, &["rev-parse", "HEAD"])
    }

    fn fetched_tip_is(&self, commit: &str) {
        let tip = "refs/remotes/origin/main";
        git(&self.at("factory"), 0, &["update-ref", tip, commit]);
    }

    fn writes(&self, path: &str, text: &str) {
        let path = self.at("factory").join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn with_a_cargo_that_tells(self) -> World {
        os::write_program(
            self.at("bin/cargo"),
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\n",
                self.at("cargo-calls").display()
            ),
        )
        .unwrap();
        self
    }
}

#[test]
fn a_fetched_pin_the_run_is_not_on_is_told_with_both_revisions_and_the_command_though_nothing_was_built()
 {
    let world = World::new().with_a_cargo_that_tells();
    let (old, new) = (world.commits(0), world.commits(1));
    world.pins(&old[..9]);
    let before = world.factory_commits(2);
    let pinned = world.pins(&new[..9].to_uppercase());
    world.factory_commits(5);
    world.writes(
        MANIFEST,
        &format!("{pinned}guards = {{ git = \"file:///wf\", rev = \"{new}\" }}\n"),
    );
    world.writes("README.md", "later");
    let tip = world.factory_commits(8);
    world.fetched_tip_is(&tip);
    let factory = world.at("factory");
    git(&factory, 8, &["reset", "-q", "--hard", &before]);

    let running = Running::on(&old, world);
    let (json, line) = running.told();
    assert_eq!(
        json["on_another_build"],
        Value::Null,
        "a comparison of executables sees no difference here"
    );
    let told = &json["branch_asks_for"];
    assert_eq!(told["answer"], "pinned", "{json:#}");
    assert_eq!(told["running"], old);
    assert_eq!(told["asked"], new[..9]);
    assert_eq!(told["since"], "2026-01-06T00:00:00Z");
    for words in [
        &old[..12],
        &new[..9],
        "since 2026-01-06",
        "git pull --ff-only origin main && toy up",
    ] {
        assert!(line.contains(words), "{words}: {line}");
    }

    running.copy_is_built_from(&new);
    running.is_told_nothing();
}

#[test]
fn a_branch_whose_pin_cannot_be_read_is_told_as_that_with_the_reason() {
    let world = World::new().with_a_cargo_that_tells();
    let pinned = world.commits(0);
    world.pins(&pinned);
    let running = Running::on(&pinned, world);
    let world = &running.world;
    running.cannot_tell("has no refs/remotes/origin/main: run git fetch origin");
    world.writes(MANIFEST, "[dependencies\n");
    world.fetched_tip_is(&world.factory_commits(1));
    running.cannot_tell("cannot read examples/toy/Cargo.toml: TOML parse error");
    std::fs::remove_file(world.at("factory").join(MANIFEST)).unwrap();
    world.fetched_tip_is(&world.factory_commits(2));
    running.cannot_tell("there is no such file");
    world.pins(&pinned);
    world.fetched_tip_is(&world.factory_commits(3));
    running.is_told_nothing();
    running.copy_is_built_from("unknown");
    running.cannot_tell("names no revision");
}

#[test]
fn a_run_built_from_the_factorys_own_tree_is_told_of_the_last_change_to_the_code_it_uses() {
    let world = World::new().with_a_cargo_that_tells();
    world.builds_with("{ path = \"../../crates/wf\" }");
    world.writes(
        "crates/wf/Cargo.toml",
        "[dependencies]\nstore = { path = \"../store\" }\n",
    );
    world.writes("crates/store/Cargo.toml", "");
    world.writes("crates/store/src/lib.rs", "one");
    let built = world.factory_commits(1);
    let running = Running::on(&built, world);
    let world = &running.world;
    world.fetched_tip_is(&built);
    running.is_told_nothing();

    world.writes("crates/store/tests/store.rs", "a test");
    world.writes("crates/unused/src/lib.rs", "unused");
    world.fetched_tip_is(&world.factory_commits(2));
    running.is_told_nothing();

    world.writes("crates/store/src/lib.rs", "two");
    let changed = world.factory_commits(3);
    world.writes("README.md", "later");
    world.fetched_tip_is(&world.factory_commits(4));
    let (json, line) = running.told();
    let told = &json["branch_asks_for"];
    assert_eq!(told["answer"], "own_tree", "{json:#}");
    assert_eq!(told["running"], built);
    assert_eq!(told["asked"], changed);
    assert_eq!(told["since"], "2026-01-04T00:00:00Z");
    assert!(
        line.contains(&built[..12])
            && line.contains(&changed[..12])
            && line.contains("git pull --ff-only origin main && toy up"),
        "{line}"
    );

    running.copy_is_built_from(&changed);
    running.is_told_nothing();
    running.copy_is_built_from(&built);
    world.writes("crates/store/src/lib.rs", "one");
    world.fetched_tip_is(&world.factory_commits(5));
    running.is_told_nothing();
    running.copy_is_built_from(&"a".repeat(40));
    running.cannot_tell("lacks aaaaaaaaaaaa");
}
