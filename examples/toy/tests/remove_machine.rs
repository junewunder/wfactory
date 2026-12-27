#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::{MadeOnce, command_in_world, until_the_digest_of_can_be_kept};

const TOY: &str = env!("CARGO_BIN_EXE_toy");
const WF: &str = env!("CARGO_BIN_EXE_toy-wf");
const REMOVE: &[&str] = &["remove", "--machine", "--yes"];

struct World(tempfile::TempDir);

fn files(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut tree = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            tree.extend(files(&path));
            tree.insert(path, None);
        } else {
            tree.insert(path.clone(), Some(fs::read(path).unwrap()));
        }
    }
    tree
}

fn wrote(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn success(ran: Output) -> String {
    assert!(ran.status.success(), "{ran:?}");
    String::from_utf8(ran.stdout).unwrap()
}

fn command_for(repository: &Path, said: &str) -> String {
    said.lines()
        .map(str::trim)
        .find(|line| line.starts_with(&format!("cd {} && ", repository.display())))
        .unwrap_or_else(|| panic!("no command for {}: {said}", repository.display()))
        .to_owned()
}

impl World {
    fn new() -> Self {
        static TOY_CACHE: MadeOnce = MadeOnce::new();
        let world = Self::empty();
        TOY_CACHE
            .put_in(&world.at("home/.cache"), |cache| {
                until_the_digest_of_can_be_kept(Path::new(TOY)).unwrap();
                let aside = Self::empty();
                success(
                    aside
                        .command(TOY, "")
                        .env("XDG_CACHE_HOME", cache)
                        .env("WF_STATE_DIR", aside.at("state"))
                        .args(["tracker", "add", "one"])
                        .output()
                        .unwrap(),
                );
            })
            .unwrap();
        world
    }

    fn empty() -> Self {
        let world = Self(tempfile::tempdir().unwrap());
        fs::create_dir(world.at("home")).unwrap();
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }

    fn command(&self, program: &str, here: &str) -> Command {
        let mut command = command_in_world(program, self.0.path());
        for var in [
            os::ADMISSION_DIR_ENV,
            "XDG_CACHE_HOME",
            "WF_SERVICE_DIR",
            "WF_USAGE_FILE",
            "WF_GITHUB_FILE",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
        ] {
            command.env_remove(var);
        }
        command
            .current_dir(self.at(here))
            .env("HOME", self.at("home"))
            .env(test_services::RUNTIME_DIR_ENV, self.at("runtime"));
        command
    }

    fn repository(&self, name: &str, state: Option<&str>) {
        success(
            self.command("git", "")
                .args(["init", "-q", name])
                .output()
                .unwrap(),
        );
        wrote(&self.at(name).join("examples/toy/Cargo.toml"), "");
        let mut add = self.command(TOY, name);
        if let Some(state) = state {
            add.env("WF_STATE_DIR", self.at(state));
        }
        success(add.args(["tracker", "add", "one"]).output().unwrap());
    }

    fn run(&self, program: &str, here: &str, args: &[&str]) -> Output {
        self.command(program, here).args(args).output().unwrap()
    }

    fn refuses(&self, why: &str) {
        let before = files(self.0.path());
        let ran = self.run(TOY, "first", REMOVE);
        assert!(!ran.status.success(), "{ran:?}");
        let said = String::from_utf8(ran.stderr).unwrap();
        assert!(said.contains(why) && said.contains("other"), "{said}");
        assert!(files(self.0.path()) == before, "a refusal changed a file");
    }
}

#[test]
fn a_temporary_home_reuses_the_toy_digest_and_removes_its_own_copy() {
    let world = World::new();
    world.repository("first", None);
    let log = rusqlite::Connection::open(world.at("first/.wf/log.db")).unwrap();
    let hashed: bool = log
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM event WHERE name = 'build.hashed')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !hashed,
        "seed each home with the cached digest so toy only hashes itself once"
    );
    let cache = world.at("home/.cache/wf/builds");
    assert!(cache.is_dir());
    success(world.run(WF, "", REMOVE));
    assert!(!cache.exists());
}

#[test]
fn after_three_repositories_the_two_left_keep_every_byte_and_the_home_is_as_it_began() {
    let world = World::empty();
    let home = world.at("home");
    let cache = format!(
        ".cache/wf/wf-1.2-x86_64-unknown-linux-musl-{}",
        "a".repeat(64)
    );
    for other in [
        ".local/bin/wf",
        ".local/state/wf/other.json",
        ".local/state/wf/factories/other.json",
        ".config/wf/other.toml",
        ".cache/wf/builds/abcd-ef",
        ".cache/wf/wf-other/wf",
        &format!("{cache}/other"),
    ] {
        wrote(&home.join(other), "another program");
    }
    let original = files(&home);
    world.repository("first", None);
    world.repository("gone", None);
    world.repository("other repo", Some("external state"));
    fs::remove_dir_all(world.at("gone")).unwrap();
    success(world.run(TOY, "first", &["install"]));
    success(world.run(TOY, "first", &["machine", "set", "slots.heavy", "2"]));
    wrote(&home.join(&cache).join("wf"), "fetched");
    for file in [
        "usage.json",
        "usage.json.codex",
        "github.json",
        "github-outage.json",
    ] {
        wrote(&home.join(".local/state/wf").join(file), "{}");
    }
    let github = home.join(".local/state/wf/github.json");
    for extension in [
        "visibility.json",
        "visibility.lock",
        &format!("titles-{}.asked.lock", "d".repeat(64)),
    ] {
        wrote(&github.with_added_extension(extension), "{}");
    }
    let before = files(world.0.path());
    let preview = success(world.run(TOY, "first", &["remove", "--machine"]));
    assert!(
        files(world.0.path()) == before,
        "the preview changed a file"
    );
    for what in [
        "first",
        "other repo",
        "external state",
        "machine.toml",
        ".local/bin/toy",
        "usage.json.codex",
        "github-outage.json",
        &cache,
    ] {
        assert!(preview.contains(what), "missing {what} in {preview}");
    }
    assert!(!preview.contains("gone"), "{preview}");
    assert_eq!(preview.matches(" remove --yes").count(), 2, "{preview}");
    let removed = success(world.run(WF, "", REMOVE));
    assert!(removed.contains("other repo"), "{removed}");
    let after = files(world.0.path());
    assert!(
        before
            .iter()
            .filter(|(path, _)| !path.starts_with(&home))
            .eq(after.iter().filter(|(path, _)| !path.starts_with(&home))),
        "a repository changed"
    );
    assert_eq!(files(&home), original);
}

#[test]
fn the_printed_command_removes_the_harness_when_only_toy_was_installed() {
    let world = World::new();
    let repo = "a repo";
    world.repository(repo, Some("external state"));
    for args in [&["install"][..], &["mcp", "--install"]] {
        success(
            world
                .command(TOY, repo)
                .env("WF_STATE_DIR", world.at("external state"))
                .args(args)
                .output()
                .unwrap(),
        );
    }
    let entry = world.at(repo).join(".mcp.json");
    assert!(entry.is_file());
    let bin = world.at("home/.local/bin");
    assert!(bin.join("toy").is_file());
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let preview = success(
        world
            .command(TOY, "")
            .env("PATH", &path)
            .args(["remove", "--machine"])
            .output()
            .unwrap(),
    );
    let command = preview
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("cd "))
        .unwrap();
    success(
        world
            .command("sh", "")
            .env("PATH", path)
            .args(["-c", command])
            .output()
            .unwrap(),
    );
    assert!(!entry.exists(), "{preview}");
    assert!(!world.at("external state").exists(), "{preview}");
}

#[test]
fn a_program_that_goes_too_is_never_the_one_printed_for_a_repository() {
    let world = World::new();
    world.repository("b", None);
    success(world.run(TOY, "b", &["mcp", "--install"]));
    let entry = world.at("b/.mcp.json");
    let fetched = world
        .at("home/.cache/wf")
        .join(format!(
            "wf-1.2.3-x86_64-unknown-linux-musl-{}",
            "a".repeat(64)
        ))
        .join("wf");
    fs::create_dir_all(fetched.parent().unwrap()).unwrap();
    fs::copy(WF, &fetched).unwrap();
    let from_the_cache = fetched.to_str().unwrap();

    let before = files(world.0.path());
    let ran = world.run(from_the_cache, "", REMOVE);
    assert!(!ran.status.success(), "{ran:?}");
    let said = String::from_utf8(ran.stderr).unwrap();
    assert!(
        said.contains(from_the_cache) && said.contains("run the command for that repository first"),
        "{said}"
    );
    assert!(files(world.0.path()) == before, "a refusal changed a file");

    world.repository("a", None);
    wrote(
        &world.at("SHA256SUMS"),
        &format!(
            "{}  wf-1.2.3-x86_64-unknown-linux-musl.tar.gz\n",
            "a".repeat(64)
        ),
    );
    success(world.run(WF, "a", &["write-launcher", "../SHA256SUMS"]));
    let removed = success(world.run(from_the_cache, "", REMOVE));
    assert!(!fetched.exists());
    let command = command_for(&world.at("b"), &removed);
    assert!(
        command.contains(&format!("sh {} remove", world.at("a/wf.sh").display())),
        "{command}"
    );
    fs::create_dir_all(fetched.parent().unwrap()).unwrap();
    fs::copy(WF, &fetched).unwrap();
    success(world.run("sh", "", &["-c", &command]));
    assert!(!entry.exists() && !world.at("b/.wf").exists(), "{command}");
}

#[test]
fn the_command_for_another_factorys_repository_takes_out_that_factorys_harness() {
    let world = World::new();
    world.repository("b", None);
    success(world.run(TOY, "b", &["mcp", "--install"]));
    let examples = world.at("b/examples");
    fs::rename(examples.join("toy"), examples.join("other")).unwrap();
    let mut launchers = Vec::new();
    for path in files(&world.at("b")).into_keys() {
        let is_settings = path == world.at("b/.mcp.json");
        if path.is_file() && (is_settings || path.starts_with(&examples)) {
            let text = fs::read_to_string(&path).unwrap();
            fs::write(&path, text.replace("toy", "other")).unwrap();
            if path.extension().is_some_and(|kind| kind == "sh") {
                launchers.push(path);
            }
        }
    }
    assert!(!launchers.is_empty());
    let preview = success(world.run(TOY, "", &["remove", "--machine"]));
    let command = command_for(&world.at("b"), &preview);
    success(world.run("sh", "", &["-c", &command]));
    assert!(!world.at("b/.mcp.json").exists(), "{command}");
    for launcher in launchers {
        assert!(!launcher.exists(), "{}", launcher.display());
    }
}

#[test]
fn records_of_jobs_in_a_macs_home_go_and_a_job_that_runs_stops_the_removal() {
    let world = World::new();
    world.repository("other", None);
    world.repository("first", None);
    let folder = world.at("home/Library/Application Support/wf");
    for file in [
        "admission.lock",
        "admission.manager-calls",
        "admission.line/a-wait",
        "supervised-jobs.lock",
        "supervised-jobs/wf-1/supervisor.log",
    ] {
        wrote(&folder.join(file), "");
    }
    wrote(&folder.join("another.txt"), "another program");
    let record = folder.join("supervised-jobs/wf-2/record.json");
    let run_by = |pid: u32| {
        let process = os::Process::running(std::process::id()).unwrap();
        json!({
            "state": "running",
            "boot": "a boot",
            "kept_by": {
                "pid": pid,
                "at": "2030-01-02T03:04:05Z",
                "started": {"at_tick": process.started},
            },
            "command": null,
            "around": [],
            "stop_timeout": {"secs": 1, "nanos": 0},
            "promise": {},
            "memory": null,
            "asleep": null,
            "end": null,
            "lost_at": null,
        })
        .to_string()
    };
    wrote(&record, &run_by(std::process::id()));
    let ran = world.run(TOY, "first", REMOVE);
    assert!(!ran.status.success(), "{ran:?}");
    let said = String::from_utf8(ran.stderr).unwrap();
    assert!(said.contains("the job wf-2 is running"), "{said}");
    assert!(record.exists());

    wrote(&record, &run_by(u32::MAX >> 1));
    success(world.run(TOY, "first", REMOVE));
    assert_eq!(
        files(&folder).into_keys().collect::<Vec<_>>(),
        [folder.join("another.txt")]
    );
}

#[test]
fn a_repository_that_lost_its_state_still_gets_a_command_for_its_harness() {
    let world = World::new();
    world.repository("first", None);
    wrote(
        &world.at("SHA256SUMS"),
        &format!(
            "{}  wf-1.2.3-x86_64-unknown-linux-musl.tar.gz\n",
            "a".repeat(64)
        ),
    );
    success(world.run(WF, "first", &["write-launcher", "../SHA256SUMS"]));
    fs::remove_dir_all(world.at("first/.wf")).unwrap();
    let before = files(&world.at("first"));
    let removed = success(world.run(WF, "", REMOVE));
    assert!(
        removed.contains(&format!("cd {} && ", world.at("first").display())),
        "{removed}"
    );
    assert!(removed.contains("sh wf.sh remove --yes"), "{removed}");
    assert_eq!(files(&world.at("first")), before);
}

#[test]
fn a_checkout_at_home_keeps_its_harness_and_loses_the_machine_files() {
    let world = World::new();
    world.repository("home", None);
    success(world.run(TOY, "home", &["install"]));
    success(world.run(TOY, "home", &["mcp", "--install"]));
    let state = files(&world.at("home/.wf"));
    let preview = success(world.run(WF, "", &["remove", "--machine"]));
    assert!(
        preview.contains(&format!("cd {} && ", world.at("home").display())),
        "{preview}"
    );
    assert!(preview.contains(".local/bin/toy"), "{preview}");
    success(world.run(WF, "", REMOVE));
    assert!(!world.at("home/.local/bin/toy").exists());
    assert!(!world.at("home/.local/state/wf/factories").exists());
    assert!(world.at("home/.mcp.json").exists());
    assert_eq!(files(&world.at("home/.wf")), state);
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "user units of systemd")]
fn a_deleted_repositorys_timers_are_listed_disabled_and_removed_by_store() {
    let world = World::new();
    world.repository("gone", None);
    let store = store::identify(&world.at("gone/.wf/state.db")).unwrap();
    let id = store.id.simple().to_string();
    let prefix = format!("wf-at-{}", &id[id.len() - 8..]);
    fs::remove_dir_all(world.at("gone")).unwrap();
    let units = world.at("home/.config/systemd/user");
    let timed = format!("{prefix}-42");
    let other = format!("wf-at-{:08x}-42", (store.id.as_u128() ^ 1) as u32);
    let keep = [
        other.as_str(),
        &format!("{prefix}-other"),
        &format!("{prefix}-1-2"),
    ];
    for name in keep.into_iter().chain([timed.as_str()]) {
        for extension in ["service", "timer"] {
            wrote(&units.join(format!("{name}.{extension}")), "");
        }
    }
    wrote(&units.join(format!("{prefix}-17.timer")), "");
    let asked = world.at("asked");
    os::write_program(
        world.at("systemctl"),
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n", asked.display()),
    )
    .unwrap();
    let run = |args: &[&str]| {
        success(
            world
                .command(WF, "")
                .env("PATH", format!("{}:/usr/bin:/bin", world.at("").display()))
                .args(args)
                .output()
                .unwrap(),
        )
    };
    let preview = run(&["remove", "--machine"]);
    assert!(
        preview.contains(&timed) && preview.contains(&format!("{prefix}-17")),
        "{preview}"
    );
    assert!(!asked.exists());
    run(REMOVE);
    let calls = fs::read_to_string(asked).unwrap();
    for verb in ["stop", "disable"] {
        assert!(
            calls
                .lines()
                .any(|line| line.contains(verb) && line.contains(&format!("{timed}.timer"))),
            "{calls}"
        );
    }
    assert!(!units.join(format!("{prefix}-17.timer")).exists());
    for extension in ["service", "timer"] {
        assert!(!units.join(format!("{timed}.{extension}")).exists());
        for name in keep {
            assert!(units.join(format!("{name}.{extension}")).exists());
            assert!(!calls.contains(name), "{calls}");
        }
    }
}

#[test]
fn an_empty_home_is_empty_again_including_the_folders() {
    let world = World::empty();
    let home = world.at("home");
    let original = files(&home);
    world.repository("first", None);
    success(world.run(TOY, "first", &["install"]));
    success(world.run(TOY, "first", &["machine", "set", "slots.heavy", "2"]));
    let answer = success(world.run(WF, "", &["remove", "--machine", "--yes", "--json"]));
    let shown: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(shown["removed"], true, "{shown}");
    assert_eq!(files(&home), original);
    success(world.run(WF, "", REMOVE));
    assert_eq!(files(&home), original);
}

#[test]
fn a_run_elsewhere_stops_removal_even_when_its_state_is_outside_that_repository() {
    let world = World::new();
    world.repository("first", None);
    world.repository("other", Some("elsewhere"));
    let path = world.at("elsewhere/state.db");
    let mut store = store::Store::open(&path, uuid::Uuid::nil()).unwrap();
    tracker::Runs::new(&mut store)
        .up(
            &tracker::Up {
                lanes: Some(1),
                ..tracker::Up::default()
            },
            "2030-01-02T03:04:05Z".parse().unwrap(),
        )
        .unwrap();
    drop(store);
    world.refuses("open run");
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "reads processes from /proc")]
fn a_session_server_elsewhere_stops_removal_until_that_process_ends() {
    let world = World::new();
    world.repository("first", None);
    world.repository("other", None);
    let path = world.at("other/.wf/session-servers/1-2.json");
    let mut process = os::Process::running(std::process::id()).unwrap();
    let record =
        |process| json!({"process": process, "ended_for_a_newer_build": false}).to_string();
    wrote(&path, &record(process));
    world.refuses("session server");
    process.started -= 1;
    wrote(&path, &record(process));
    success(world.run(TOY, "first", REMOVE));
}

#[test]
fn a_state_that_cannot_be_checked_is_not_assumed_idle() {
    let world = World::new();
    world.repository("first", None);
    world.repository("other", None);
    wrote(&world.at("other/.wf/state.db"), "unreadable");
    world.refuses("cannot check");
}

#[test]
fn machine_removal_leaves_repository_options_to_repository_removal() {
    let world = World::new();
    world.repository("first", None);
    for program in [WF, TOY] {
        for conflict in [&["--with-harness"][..], &["--discard", "mine"]] {
            let ran = world.run(program, "first", &[REMOVE, conflict].concat());
            assert!(!ran.status.success(), "{ran:?}");
        }
    }
    assert!(world.at("first/.wf/state.db").is_file());
}

#[test]
fn a_machine_setting_inside_a_listed_repository_cannot_be_removed_through_a_link() {
    for repo in ["first", "home"] {
        let world = World::new();
        world.repository(repo, None);
        let settings = world.at(repo).join("settings");
        let file = settings.join("wf/machine.toml");
        wrote(&file, "mine");
        std::os::unix::fs::symlink(settings, world.at("home/.config")).unwrap();
        let preview = success(world.run(WF, "", &["remove", "--machine"]));
        assert!(
            preview.contains(&format!("cd {} && ", world.at(repo).display())),
            "{preview}"
        );
        assert!(preview.contains("inside a listed repository"), "{preview}");
        let ran = world.run(WF, "", REMOVE);
        assert!(!ran.status.success(), "{ran:?}");
        assert!(
            String::from_utf8_lossy(&ran.stderr).contains("inside a listed repository"),
            "{ran:?}"
        );
        assert_eq!(fs::read_to_string(file).unwrap(), "mine");
        assert!(world.at("home/.local/state/wf/factories").exists());
    }
}
