#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use test_services::{StandIn, command_in_world};
use toy::MANIFEST;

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
        let state = world.at("factory/.wf");
        std::fs::create_dir(&state).unwrap();
        drop(store::Store::open(&state.join("state.db"), uuid::Uuid::now_v7()).unwrap());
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
        let output = self.runs(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn runs(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut path = vec![self.at("bin"), self.at("services")];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let mut command = command_in_world(env!("CARGO_BIN_EXE_toy"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("factory"))
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("TZ", "UTC")
            .env("CARGO_HOME", self.at("cargo"))
            .env_remove(toy::SCOPES_ENV);
        command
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

fn toy_calls(world: &World, args: &[&str]) -> Vec<String> {
    let notes = world.json(args)["notes"].clone();
    let notes = notes.as_array().unwrap().iter();
    notes
        .map(|note| note["method"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn unused_since_a_revision_lists_only_the_calls_added_after_it() {
    let world = World::new();
    let wf = world.at("wf");
    world.commits(0);
    let no_wf = git(&wf, 0, &["rev-parse", "HEAD"]);
    let holds = |path: &str, text: &str| {
        let path = wf.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        git(&wf, 1, &["add", "-A"]);
        world.commits(1)
    };
    let no_listing = holds("crates/wf/Cargo.toml", "");
    let every = toy_calls(&world, &["unused"]);
    assert!(every.len() > 1, "{every:?}");
    let declared: String = every[1..]
        .iter()
        .map(|method| format!("    pub fn {method}(mut self) -> Factory {{\n    }}\n"))
        .collect();
    let last = &every[0];
    let only_in_source = holds(
        "crates/wf/src/factory.rs",
        &format!(
            "impl Factory {{\n{declared}}}\n\nimpl Lamp {{\n    pub fn {last}(self) {{\n    }}\n}}\n"
        ),
    );
    let listed = |methods: &[String]| -> String {
        let lines = methods.iter();
        lines
            .map(|method| format!("fn Factory::{method}(self) -> Factory, in impl Factory\n"))
            .collect()
    };
    let before_the_last = holds("crates/wf/api.txt", &listed(&every[1..]));
    let with_the_last = holds("crates/wf/api.txt", &listed(&every));
    world.pins(&with_the_last);

    let since = |revision: &str| toy_calls(&world, &["unused", "--since", revision]);
    assert_eq!(since(&before_the_last), every[..1]);
    assert_eq!(since(&before_the_last[..9]), every[..1]);
    assert_eq!(since(&no_listing), every);
    assert_eq!(since(&only_in_source), every[..1]);
    assert!(since("trunk").is_empty());
    let said = world.says(&["unused", "--since", "trunk"]);
    assert!(said.contains(&with_the_last[..12]), "{said}");

    for (revision, why) in [
        ("no-such-branch", "names no commit"),
        (&no_wf, "holds no crates/wf"),
    ] {
        let refused = world.runs(&["unused", "--since", revision]);
        assert!(!refused.status.success());
        let refused = String::from_utf8(refused.stderr).unwrap();
        assert!(refused.contains(why), "{refused}");
    }
}

#[test]
fn unused_since_reads_the_checkouts_own_history_when_wf_is_built_from_a_folder() {
    let world = World::new();
    let every = toy_calls(&world, &["unused"]);
    world.builds_with("{ path = \"../../crates/wf\" }");
    let factory = world.at("factory");
    std::fs::create_dir_all(factory.join("crates/wf")).unwrap();
    let listing: String = every[1..]
        .iter()
        .map(|method| format!("fn Factory::{method}(self) -> Factory, in impl Factory\n"))
        .collect();
    std::fs::write(factory.join("crates/wf/api.txt"), listing).unwrap();
    git(&factory, 1, &["add", "crates"]);
    git(&factory, 1, &["commit", "-q", "-m", "work"]);
    let since = toy_calls(&world, &["unused", "--since", "HEAD"]);
    assert_eq!(since, every[..1]);
}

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

const LOCK_FILE: &str = "examples/toy/Cargo.lock";
const HARNESS: &str = "examples/toy/src/main.rs";
const LAMP: &str =
    "pub struct Lamp;\npub fn lamp() -> Lamp { Lamp }\npub fn brightness() -> u32 { 1 }\n";
const MOVED_BRANCH: &str = "wf-update/";

struct Movable {
    world: World,
    services: StandIn,
    pinned: String,
}

impl Movable {
    fn new() -> Movable {
        let world = World::new();
        let services = StandIn::install(world.at("services")).unwrap();
        let movable = Movable {
            world,
            services,
            pinned: String::new(),
        };
        movable.write(
            "wf/Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\"]\n",
        );
        movable.write("wf/crates/wf/Cargo.toml", &package("wf", ""));
        movable.write(
            "wf/crates/guards/Cargo.toml",
            &package("guards", "wf = { path = \"../wf\" }"),
        );
        movable.write(
            "wf/crates/guards/src/lib.rs",
            "pub fn watches(_: &wf::Lamp) {}\n",
        );
        movable.note(1, "a desk");
        let pinned = movable.releases(LAMP);

        std::fs::create_dir(movable.world.at("other")).unwrap();
        git(
            &movable.world.at("other"),
            0,
            &["init", "-q", "-b", "trunk"],
        );
        movable.write("other/Cargo.toml", &package("other", ""));
        movable.write("other/src/lib.rs", "");
        movable.commit("other");

        let from_wf = |name: &str| format!("{name} = {}", movable.source("wf", &pinned));
        movable.write(
            &format!("factory/{MANIFEST}"),
            &format!(
                "{}\nother = {{ git = \"file://{}\", branch = \"trunk\" }}\n[workspace]\n",
                package("toy", &format!("{}\n{}", from_wf("wf"), from_wf("guards"))),
                movable.world.at("other").display()
            ),
        );
        movable.write(
            &format!("factory/{HARNESS}"),
            "fn main() { guards::watches(&wf::lamp()); }\n#[test]\nfn it_is_dim() { assert_eq!(wf::brightness(), 1); }\n",
        );
        movable.write("factory/.gitignore", ".wf/\ntarget/\n");
        Movable { pinned, ..movable }.published()
    }

    fn published(self) -> Movable {
        let factory = self.world.at("factory");
        self.locks();
        git(
            self.world.dir.path(),
            0,
            &["init", "-q", "--bare", "origin"],
        );
        let origin = self.world.at("origin");
        let origin = origin.to_str().unwrap();
        git(&factory, 0, &["remote", "add", "origin", origin]);
        self.commit("factory");
        git(&factory, 0, &["push", "-q", "origin", "trunk:main"]);
        self
    }

    fn locks(&self) {
        let locked = Command::new("cargo")
            .args(["generate-lockfile", "--manifest-path", MANIFEST])
            .current_dir(self.world.at("factory"))
            .env("CARGO_HOME", self.world.at("cargo"))
            .output()
            .unwrap();
        assert!(locked.status.success(), "{locked:?}");
    }

    fn lands_in_the_factory(&self) {
        self.locks();
        self.commit("factory");
        self.factory_git(&["push", "-q", "origin", "trunk:main"]);
    }

    fn other_asks_for(&self, wf: &str) {
        self.write("other/Cargo.toml", &package("other", &format!("wf = {wf}")));
        self.commit("other");
        self.lands_in_the_factory();
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.world.at(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn source(&self, repository: &str, revision: &str) -> String {
        format!(
            "{{ git = \"file://{}\", rev = \"{revision}\" }}",
            self.world.at(repository).display()
        )
    }

    fn commit(&self, repository: &str) -> String {
        let at = self.world.at(repository);
        git(&at, 1, &["add", "-A"]);
        git(&at, 1, &["commit", "-q", "-m", "work"]);
        git(&at, 1, &["rev-parse", "HEAD"])
    }

    fn note(&self, number: u32, changed: &str) {
        self.write(
            &format!("wf/crates/wf/changes/{number:04}-note.txt"),
            &format!("What changed: {changed} is new.\nWhat to do: use {changed}.\n"),
        );
    }

    fn releases(&self, library: &str) -> String {
        self.write("wf/crates/wf/src/lib.rs", library);
        self.commit("wf")
    }

    fn factory_git(&self, args: &[&str]) -> String {
        git(&self.world.at("factory"), 2, args)
    }

    fn tree(&self, revision: &str) -> PathBuf {
        self.world
            .state_dir()
            .join("update")
            .join(&revision[..12])
            .join("tree")
    }

    fn fails(&self, args: &[&str]) -> String {
        let output = self.world.runs(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        String::from_utf8([output.stdout, output.stderr].concat()).unwrap()
    }

    fn committed_nothing(&self, revision: &str) {
        let branch = format!("{MOVED_BRANCH}{}", &revision[..12]);
        assert_eq!(
            self.factory_git(&["rev-parse", &branch]),
            self.factory_git(&["rev-parse", "origin/main"])
        );
        let left = std::fs::read_to_string(self.tree(revision).join(MANIFEST)).unwrap();
        assert_eq!(left.matches(revision).count(), 2, "{left}");
    }
}

fn package(name: &str, dependencies: &str) -> String {
    format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{dependencies}\n"
    )
}

#[test]
fn an_update_leaves_one_commit_on_a_branch_and_the_operators_checkout_and_the_open_run_as_they_were()
 {
    let movable = Movable::new();
    movable.note(2, "a lamp");
    let newest = movable.releases(&format!("{LAMP}pub fn colour() {{}}\n"));
    movable.write("other/src/lib.rs", "pub fn later() {}\n");
    movable.commit("other");
    let Movable {
        world,
        services,
        pinned,
    } = movable;
    let running = Running::on(&pinned, world);
    let run_before = running.world.json(&["status"])["run"].clone();
    assert!(run_before.is_object(), "{run_before}");
    let movable = Movable {
        world: running.world,
        services,
        pinned,
    };
    movable.write(&format!("factory/{HARNESS}"), "an edit under way");
    movable.write("factory/notes.txt", "untracked");
    let operators = || {
        (
            movable.factory_git(&["status", "--porcelain", "--branch"]),
            movable.factory_git(&["rev-parse", "HEAD"]),
            movable.factory_git(&["diff"]),
            movable.factory_git(&["worktree", "list"]),
            std::fs::read(
                movable
                    .world
                    .state_dir()
                    .join("run")
                    .join(running.build.hex())
                    .join("toy"),
            )
            .unwrap(),
        )
    };
    let before = operators();

    let said = movable.world.says(&["update"]);
    assert_eq!(operators(), before);
    assert_eq!(movable.world.json(&["status"])["run"], run_before);
    assert_eq!(movable.services.started().len(), 2, "a build and a test");
    assert!(
        said.contains("a lamp is new") && !said.contains("a desk is new"),
        "{said}"
    );
    let branch = format!("{MOVED_BRANCH}{}", &newest[..12]);
    assert!(
        said.contains(&format!("git push origin {branch}")),
        "{said}"
    );
    let on_it = format!("origin/main..{branch}");
    assert_eq!(movable.factory_git(&["rev-list", "--count", &on_it]), "1");
    assert_eq!(
        movable.factory_git(&["diff", "--name-only", "origin/main", &branch]),
        format!("{LOCK_FILE}\n{MANIFEST}")
    );
    let show = |file: &str| movable.factory_git(&["show", &format!("{branch}:{file}")]);
    let (manifest, lock) = (show(MANIFEST), show(LOCK_FILE));
    for moved in [&manifest, &lock] {
        assert!(!moved.contains(&movable.pinned), "{moved}");
    }
    assert_eq!(manifest.matches(&newest).count(), 2, "{manifest}");
    let other = |lock: &str| {
        lock.lines()
            .find(|line| line.contains("/other?"))
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        other(&lock),
        other(&movable.factory_git(&["show", &format!("origin/main:{LOCK_FILE}")])),
        "a package of another repository stays at its commit"
    );
    assert_eq!(
        git(
            &movable.world.at("origin"),
            0,
            &["for-each-ref", "--format=%(refname)"]
        ),
        "refs/heads/main",
        "nothing is pushed"
    );

    let again = movable.fails(&["update"]);
    assert!(again.contains("land it, or remove it"), "{again}");
    let there = movable
        .world
        .json(&["update", "--to", &movable.pinned[..9]]);
    assert_eq!(there["answer"], "nothing_to_move", "{there}");
    assert_eq!(operators(), before);
}

#[test]
fn a_repository_with_no_remote_moves_from_its_own_branch_and_is_told_to_merge_it() {
    let movable = Movable::new();
    let newest = movable.releases(&format!("{LAMP}pub fn colour() {{}}\n"));
    movable.factory_git(&["remote", "remove", "origin"]);
    movable.factory_git(&["branch", "-m", "main"]);

    let said = movable.world.says(&["update"]);

    let branch = format!("{MOVED_BRANCH}{}", &newest[..12]);
    let land = format!("git switch main && git merge --ff-only {branch}");
    assert!(
        said.contains(&land) && !said.contains("git push") && !said.contains("pull request"),
        "{said}"
    );
    movable.factory_git(&["merge", "-q", "--ff-only", &branch]);
    let manifest = movable.factory_git(&["show", &format!("main:{MANIFEST}")]);
    assert_eq!(manifest.matches(&newest).count(), 2, "{manifest}");
}

#[test]
fn a_wf_that_breaks_the_build_or_the_harness_tests_commits_nothing_and_shows_the_notes_beside_the_errors()
 {
    let movable = Movable::new();
    movable.note(2, "a lamp");
    let brighter = movable.releases(&LAMP.replace("{ 1 }", "{ 2 }"));
    movable.note(3, "a door");
    let broken = movable.releases(&LAMP.replace("lamp()", "lantern()"));

    let build = movable.fails(&["update"]);
    for words in [
        "a lamp is new",
        "a door is new",
        "failed at the build",
        "cannot find function `lamp`",
        "git worktree remove --force",
    ] {
        assert!(build.contains(words), "{words}: {build}");
    }
    movable.committed_nothing(&broken);
    let again = movable.fails(&["update"]);
    assert!(again.contains("left its work tree"), "{again}");

    let output = movable.world.runs(&["--json", "update", "--to", &brighter]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let told: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(told["answer"], "failed", "{told:#}");
    assert_eq!(told["step"], "tests", "{told:#}");
    assert!(
        told["errors"].as_str().unwrap().contains("it_is_dim"),
        "{told:#}"
    );
    assert_eq!(told["notes"]["notes"].as_array().unwrap().len(), 1);
    movable.committed_nothing(&brighter);
}

#[test]
fn a_dependency_that_keeps_the_old_wf_fails_the_update_before_anything_is_built() {
    let movable = Movable::new();
    movable.other_asks_for(&movable.source("wf", &movable.pinned));
    let newest = movable.releases(&format!("{LAMP}pub fn colour() {{}}\n"));
    let said = movable.fails(&["update"]);
    for words in [
        "two copies of the library",
        &format!("wf at {}", &movable.pinned[..12]),
        "has no change note after 1",
    ] {
        assert!(said.contains(words), "{words}: {said}");
    }
    movable.committed_nothing(&newest);
    assert_eq!(movable.services.started(), Vec::<String>::new());

    let unknown = movable.fails(&["update", "--to", "no-such-branch"]);
    assert!(unknown.contains("names no commit"), "{unknown}");
}

#[test]
fn a_pin_already_moved_by_hand_and_written_short_ends_up_spelled_as_the_others() {
    let movable = Movable::new();
    let newest = movable.releases(&format!("{LAMP}pub fn colour() {{}}\n"));
    let manifest = format!("factory/{MANIFEST}");
    let by_hand = std::fs::read_to_string(movable.world.at(&manifest))
        .unwrap()
        .replacen(&movable.pinned, &newest[..7], 1);
    movable.write(&manifest, &by_hand);
    movable.lands_in_the_factory();

    movable.world.says(&["update"]);
    let branch = format!("{MOVED_BRANCH}{}", &newest[..12]);
    let show = |file: &str| movable.factory_git(&["show", &format!("{branch}:{file}")]);
    let (manifest, lock) = (show(MANIFEST), show(LOCK_FILE));
    let whole = format!("rev = \"{newest}\"");
    assert_eq!(manifest.matches(&whole).count(), 2, "{manifest}");
    assert_eq!(lock.matches("name = \"wf\"").count(), 1, "{lock}");
}

#[test]
fn a_dependency_that_names_the_new_commit_differently_fails_the_update_as_a_second_copy() {
    let movable = Movable::new();
    let newest = movable.releases(&format!("{LAMP}pub fn colour() {{}}\n"));
    let wf = format!("file://{}", movable.world.at("wf").display());
    movable.other_asks_for(&format!("{{ git = \"{wf}\", branch = \"trunk\" }}"));
    let said = movable.fails(&["update"]);
    for words in [
        "two copies of the library",
        &format!("wf from {wf}?branch=trunk"),
        &format!("wf from {wf}?rev={newest}"),
    ] {
        assert!(said.contains(words), "{words}: {said}");
    }
    movable.committed_nothing(&newest);
    assert_eq!(movable.services.started(), Vec::<String>::new());
}

const EDIT: &str = "s/wf::lamp()/wf::lantern()/";

impl Movable {
    fn lane_and_lander(&self) {
        let cargo = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("cargo"))
            .find(|cargo| cargo.is_file())
            .unwrap();
        let home = self.world.at("cargo");
        os::write_program(
            self.world.at("bin/cargo"),
            format!(
                "#!/bin/sh\nCARGO_HOME='{}' exec '{}' \"$@\"\n",
                home.display(),
                cargo.display()
            ),
        )
        .unwrap();
        let worker = self.world.at("bin/worker");
        os::write_program(
            &worker,
            format!(
                "#!/bin/sh\nset -eu\ngrep -q 'a door is new' \"$WF_PROMPT_FILE\"\nsed -i '{EDIT}' {HARNESS}\neval \"$WF_SUBMIT --outcome done --report 'uses the lantern'\"\n"
            ),
        )
        .unwrap();
        for args in [
            &["lane", "--name", "t", "--until-empty"][..],
            &["lander", "--until-empty"],
        ] {
            let output = self
                .world
                .command(args)
                .env("TOY_WORKER", &worker)
                .env("WF_USAGE_FILE", self.world.at("usage.json"))
                .env("WF_GITHUB_FILE", self.world.at("github.json"))
                .env(toy::POLL_MS_ENV, "100")
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
        }
    }

    fn units(&self) -> Vec<Value> {
        let listed = self.world.json(&["tracker", "list"]);
        listed.as_array().unwrap().clone()
    }

    fn at_the_origin(&self, file: &str) -> String {
        git(
            &self.world.at("origin"),
            0,
            &["show", &format!("main:{file}")],
        )
    }
}

#[test]
fn an_update_that_breaks_the_build_is_queued_once_and_lands_with_the_edit_a_session_makes() {
    let movable = Movable::new();
    movable.note(2, "a door");
    let broken = movable.releases(&LAMP.replace("lamp()", "lantern()"));
    let before = movable.factory_git(&["worktree", "list"]);

    let queued = movable.world.json(&["update", "--queue"]);
    assert_eq!(queued["answer"], "queued", "{queued:#}");
    assert_eq!(queued["step"], "build", "{queued:#}");
    assert_eq!(movable.factory_git(&["worktree", "list"]), before);
    let branches = ["branch", "--list", "wf-update/*"];
    assert_eq!(movable.factory_git(&branches), "");
    let units = movable.units();
    assert_eq!(units.len(), 1, "{units:?}");
    let unit = &units[0];
    assert_eq!(unit["state"], "queued", "no unit is taken: {unit:#}");
    assert_eq!(unit["kind"], toy::UPDATES);
    assert!(unit["key"].as_str().unwrap().contains(&broken), "{unit:#}");
    let start = unit["starts_from"].as_str().unwrap();
    assert_eq!(
        movable.factory_git(&["rev-parse", queued["ref"].as_str().unwrap()]),
        start
    );
    assert_eq!(
        movable.factory_git(&["diff", "--name-only", "origin/main", start]),
        format!("{LOCK_FILE}\n{MANIFEST}")
    );
    let body = unit["body"].as_str().unwrap();
    for told in [
        &movable.pinned,
        &broken,
        "a door is new",
        "cannot find function `lamp`",
        "src/main.rs:1",
    ] {
        assert!(body.contains(told), "{told}: {body}");
    }
    let world = movable.world.dir.path().canonicalize().unwrap();
    let home = std::env::home_dir().unwrap();
    for path in [movable.world.dir.path(), &world, &home] {
        let path = path.to_str().unwrap();
        assert!(!body.contains(path), "{path}: {body}");
    }

    let jobs = movable.services.started().len();
    let again = movable.world.json(&["update", "--queue"]);
    assert_eq!(again["answer"], "already_open", "{again:#}");
    assert_eq!(again["unit"], unit["id"], "{again:#}");
    movable.write("wf/later.txt", "later");
    let newer = movable.commit("wf");
    let said = movable.world.says(&["update", "--queue"]);
    for words in [
        "the newest wf is now",
        &newer[..12],
        &broken[..12],
        "tracker drop 1",
    ] {
        assert!(said.contains(words), "{words}: {said}");
    }
    assert_eq!(movable.units().len(), 1);
    assert_eq!(movable.services.started().len(), jobs, "nothing is built");

    movable.lane_and_lander();
    let worked = movable.world.json(&["tracker", "show", "1"]);
    assert_eq!(worked["unit"]["state"], "done", "{worked:#}");
    assert!(movable.at_the_origin(HARNESS).contains("wf::lantern()"));
    for file in [MANIFEST, LOCK_FILE] {
        let landed = movable.at_the_origin(file);
        assert!(
            landed.contains(&broken) && !landed.contains(&movable.pinned),
            "{landed}"
        );
    }
}

#[test]
fn a_failure_before_the_build_is_not_queued_and_says_why() {
    let movable = Movable::new();
    movable.other_asks_for(&movable.source("wf", &movable.pinned));
    let newest = movable.releases(&format!("{LAMP}pub fn colour() {{}}\n"));
    let said = movable.fails(&["update", "--queue"]);
    assert!(
        said.contains("No unit was added") && said.contains("two copies of the library"),
        "{said}"
    );
    movable.committed_nothing(&newest);
    assert_eq!(movable.units(), Vec::<Value>::new());
}
