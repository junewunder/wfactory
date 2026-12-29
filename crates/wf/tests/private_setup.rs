#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::{command_in_world, in_a_terminal};

const MINE: &str = "format = 1\n\n[check.mine]\ncommand = \"true\"\ntime = \"1m\"\n\n[job.sweep]\ncommand = \"true\"\ntime = \"1m\"\n\n[tool.say]\ncommand = \"true\"\ndescription = \"Say it\"\ntime = \"1m\"\n";
const THEIRS: &str = "format = 1 # ours\n\n[check.theirs]\ncommand = \"true\"\ntime = \"1m\"\n";
const CLAUDE_HELD: &str = "{\n  \"userID\": \"x\",\n  \"projects\": {\n    \"/elsewhere\": {\n      \"allowedTools\": []\n    }\n  }\n}\n";
const CODEX_HELD: &str = "model = 'x' # why\n\n[mcp_servers.zed]\ncommand = 'z'\n";

struct World {
    dir: tempfile::TempDir,
}

fn git(folder: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap()
}

fn said(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["home/.codex", "home/.claude", "it's a repo", "other"] {
            std::fs::create_dir_all(world.at(folder)).unwrap();
        }
        world.write("home/.claude.json", CLAUDE_HELD);
        let only_mine = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(world.at("home/.claude.json"), only_mine).unwrap();
        world.write("home/.codex/config.toml", CODEX_HELD);
        for repository in [world.repo(), world.at("other")] {
            git(&repository, &["init", "-q", "-b", "main"]);
            std::fs::write(repository.join(".gitignore"), "ignored\n").unwrap();
            std::fs::write(repository.join("ignored"), "").unwrap();
            git(&repository, &["add", ".gitignore"]);
            git(&repository, &["commit", "-qm", "first"]);
        }
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(path)
    }

    fn repo(&self) -> PathBuf {
        self.at("it's a repo")
    }

    fn add_submodule(&self) -> PathBuf {
        git(
            &self.repo(),
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                "../other",
                "inner",
            ],
        );
        self.repo().join("inner")
    }

    fn private(&self, file: &str) -> PathBuf {
        self.repo().join(".wf/private").join(file)
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.at(path), text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.at(path)).unwrap()
    }

    fn command(&self, program: &str, folder: &Path) -> Command {
        let mut command = command_in_world(program, self.dir.path());
        command
            .current_dir(folder)
            .env("HOME", self.at("home"))
            .stdin(Stdio::null());
        let of_a_session = [
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "WF_STATE_DIR",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
        ];
        for name in of_a_session.iter().chain(wf::SET_BY_AN_AGENT_APP) {
            command.env_remove(name);
        }
        command
    }

    fn wf_in(&self, folder: &Path, args: &[&str]) -> Output {
        let mut command = self.command(env!("CARGO_BIN_EXE_wf-without-guides"), folder);
        command.args(args).output().unwrap()
    }

    fn answers_in(&self, folder: &Path, args: &[&str]) -> Value {
        let ran = self.wf_in(folder, &[&["--json"], args].concat());
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap()
    }

    fn answers(&self, args: &[&str]) -> Value {
        self.answers_in(&self.repo(), args)
    }

    fn refuses(&self, args: &[&str]) -> String {
        let ran = self.wf_in(&self.repo(), args);
        assert!(!ran.status.success(), "{args:?}: {ran:?}");
        said(&ran)
    }

    fn accepts_the_repositorys_file(&self) {
        let mut command = self.command(env!("CARGO_BIN_EXE_wf-without-guides"), &self.repo());
        command.arg("trust");
        let trusted = in_a_terminal(command, "yes").unwrap();
        assert_eq!(trusted.code, Some(0), "{}", trusted.shown);
    }

    fn set_up_with(&self, file: &str) {
        self.answers(&["setup", "--private"]);
        std::fs::write(self.private("wf.toml"), file).unwrap();
    }

    fn entry_of_claude_code(&self, folder: &Path) -> Option<Value> {
        let common = git(
            folder,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        let main = Path::new(common.trim()).parent().unwrap().to_owned();
        let settings: Value = serde_json::from_str(&self.read("home/.claude.json")).unwrap();
        settings["projects"]
            .get(main.to_str().unwrap())
            .and_then(|project| project["mcpServers"].get("wf"))
            .cloned()
    }

    fn entry_of_codex(&self) -> Option<Value> {
        let settings: Value = toml::from_str(&self.read("home/.codex/config.toml")).unwrap();
        settings["mcp_servers"].get("wf").cloned()
    }

    fn offered_by(&self, entry: Option<Value>, folder: &Path) -> Vec<Value> {
        let Some(entry) = entry else {
            return Vec::new();
        };
        let args = entry["args"].as_array().unwrap().iter();
        let mut server = self
            .command(entry["command"].as_str().unwrap(), folder)
            .args(args.map(|arg| arg.as_str().unwrap()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = server.stdin.take().unwrap();
        for (id, method, params) in [
            (
                0,
                "initialize",
                json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
            ),
            (1, "tools/list", json!({})),
        ] {
            let asked = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            writeln!(stdin, "{asked}").unwrap();
        }
        drop(stdin);
        let answered = server.wait_with_output().unwrap();
        let answers: Vec<Value> = String::from_utf8(answered.stdout.clone())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let result = |id: i64| {
            let found = answers.iter().find(|answer| answer["id"] == id);
            found.unwrap_or_else(|| panic!("{answered:?}"))["result"].clone()
        };
        assert_eq!(result(0)["protocolVersion"], "2025-06-18");
        let tools = result(1)["tools"].as_array().unwrap().clone();
        if tools.is_empty() {
            assert_eq!(result(0)["instructions"], "");
        }
        tools
    }

    fn offered_in_each_app(&self, folder: &Path) -> [Vec<Value>; 2] {
        [
            self.offered_by(self.entry_of_claude_code(folder), folder),
            self.offered_by(self.entry_of_codex(), folder),
        ]
    }

    fn assert_each_app_offers(&self, folder: &Path, checks: &[&str]) {
        for tools in self.offered_in_each_app(folder) {
            let run_check = tools.iter().find(|tool| tool["name"] == "run_check");
            let offered = &run_check.unwrap()["inputSchema"]["properties"]["check"]["enum"];
            for check in checks {
                let offers = offered.as_array().unwrap().contains(&json!(check));
                assert!(offers, "{check} in {offered}");
            }
        }
    }

    fn git_status(&self) -> BTreeSet<String> {
        let shown = git(&self.repo(), &["status", "--porcelain", "--ignored"]);
        shown.lines().map(str::to_owned).collect()
    }
}

#[test]
fn a_private_setup_changes_nothing_git_sees_and_serves_every_worktree_and_no_other_repository() {
    let world = World::new();
    let before = world.git_status();
    world.set_up_with(MINE);
    let new: Vec<String> = world.git_status().difference(&before).cloned().collect();
    assert_eq!(new, ["!! .wf/"]);
    assert!(before.is_subset(&world.git_status()));

    let below = world.repo().join("below");
    std::fs::create_dir(&below).unwrap();
    let tree = world.at("tree");
    git(
        &world.repo(),
        &["worktree", "add", "-q", tree.to_str().unwrap()],
    );
    for folder in [&world.repo(), &below, &tree] {
        world.assert_each_app_offers(folder, &["mine"]);
    }
    for folder in [world.at("other"), world.at("home")] {
        let of_codex = world.offered_by(world.entry_of_codex(), &folder);
        assert!(of_codex.is_empty(), "{of_codex:?}");
    }
    assert_eq!(world.entry_of_claude_code(&world.at("other")), None);

    let kept = world.answers(&["setup", "--private"]);
    assert_eq!(kept["file_is_new"], false);
    let settings = kept["settings"].as_array().unwrap();
    assert!(settings.iter().all(|written| written["changed"] == false));
    assert_eq!(
        std::fs::read_to_string(world.private("wf.toml")).unwrap(),
        MINE
    );
    let mode = world.at("home/.claude.json").metadata().unwrap();
    assert_eq!(mode.permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_submodule_can_use_the_private_harness_of_its_superproject() {
    let world = World::new();
    world.set_up_with(MINE);
    let inner = world.add_submodule();
    let tools = world.offered_by(world.entry_of_codex(), &inner);
    assert!(
        tools.iter().any(|tool| tool["name"] == "run_check"),
        "{tools:?}"
    );
    let ran = world.wf_in(&inner, &["run-check", "mine"]);
    assert!(ran.status.success(), "{ran:?}");
    assert!(!inner.join(".wf").exists());
}

#[test]
fn a_submodule_gets_its_own_launcher_and_private_harness_beside_an_outer_pin() {
    let world = World::new();
    let outer = world.repo();
    let inner = world.add_submodule();
    let pin = |top: &Path, version: &str| {
        let archive = format!("wf-{version}-x86_64-unknown-linux-musl.tar.gz");
        world.write("SUMS", &format!("{}  {archive}\n", "0a".repeat(32)));
        world.answers_in(top, &["write-launcher", world.at("SUMS").to_str().unwrap()]);
        std::fs::read_to_string(top.join("wf.sh")).unwrap()
    };
    std::fs::write(outer.join("wf.toml"), THEIRS).unwrap();
    let original = pin(&outer, "9.8.7");
    git(&outer, &["add", "wf.sh", "wf.toml"]);
    git(&outer, &["commit", "-qm", "shared harness"]);
    let own = pin(&inner, env!("CARGO_PKG_VERSION"));
    assert_ne!(original, own);
    let setup = world.answers_in(&inner, &["setup", "--private"]);
    let file = inner.join(".wf/private/wf.toml");
    assert_eq!(setup["file"], json!(file));
    assert!(file.is_file());
    assert!(inner.join(".wf/private/wf.sh").is_file());
    let settings: Value = serde_json::from_str(&world.read("home/.claude.json")).unwrap();
    assert!(settings["projects"][inner.to_str().unwrap()]["mcpServers"]["wf"].is_object());
    assert!(world.entry_of_claude_code(&outer).is_none());
    assert!(!outer.join(".wf/private").exists());
    assert_eq!(
        std::fs::read_to_string(outer.join("wf.sh")).unwrap(),
        original
    );
    assert_eq!(
        std::fs::read_to_string(outer.join("wf.toml")).unwrap(),
        THEIRS
    );
}

#[test]
fn a_submodule_cannot_update_convert_or_remove_the_outer_harness() {
    let world = World::new();
    let inner = world.add_submodule();
    world.set_up_with(MINE);
    std::fs::write(world.repo().join("wf.toml"), THEIRS).unwrap();
    let settings = world.read("home/.claude.json");
    let update = world.wf_in(&inner, &["update", "--check"]);
    assert!(!update.status.success(), "{update:?}");
    assert!(
        said(&update).contains("unrecognized subcommand"),
        "{update:?}"
    );
    let convert = world.wf_in(&inner, &["write-crate", "new-factory"]);
    assert!(!convert.status.success(), "{convert:?}");
    assert!(
        said(&convert).contains(inner.join("wf.toml").to_str().unwrap()),
        "{convert:?}"
    );
    assert!(!world.repo().join("harness").exists());
    world.answers_in(&inner, &["remove", "--yes"]);
    assert_eq!(world.read("home/.claude.json"), settings);
    assert_eq!(
        std::fs::read_to_string(world.private("wf.toml")).unwrap(),
        MINE
    );
    assert!(!inner.join(".wf").exists());
}

#[test]
fn remove_takes_out_one_repositorys_entries_and_with_the_last_everything() {
    let world = World::new();
    world.set_up_with(MINE);
    world.answers_in(&world.at("other"), &["setup", "--private"]);
    let listed = world.answers(&["remove"]);
    let items = listed["items"].to_string();
    for named in [".claude.json", "wf-private.sh", ".wf/private/wf.toml"] {
        assert!(items.contains(named), "{named}: {items}");
    }
    world.answers(&["remove", "--yes"]);
    assert!(!world.repo().join(".wf").exists());
    assert_eq!(world.entry_of_claude_code(&world.repo()), None);
    let of_codex = world.offered_by(world.entry_of_codex(), &world.repo());
    assert!(of_codex.is_empty(), "{of_codex:?}");
    let still_there = world.offered_in_each_app(&world.at("other"));
    assert!(still_there.iter().all(|tools| !tools.is_empty()));

    world.answers_in(&world.at("other"), &["remove", "--yes"]);
    assert_eq!(world.read("home/.claude.json"), CLAUDE_HELD);
    assert_eq!(world.read("home/.codex/config.toml"), CODEX_HELD);
    assert!(!world.at("home/.codex/wf-private.sh").exists());
}

#[test]
fn remove_with_another_state_directory_refuses_and_leaves_the_private_harness_whole() {
    let world = World::new();
    world.set_up_with(MINE);
    let elsewhere = world.at("state");
    let given = |args: &[&str]| {
        let mut command = world.command(env!("CARGO_BIN_EXE_wf-without-guides"), &world.repo());
        command.env("WF_STATE_DIR", &elsewhere).args(args);
        command.output().unwrap()
    };
    let ran = given(&["run-check", "mine"]);
    assert!(ran.status.success(), "{ran:?}");
    assert!(elsewhere.is_dir());
    let (claude, codex) = (
        world.read("home/.claude.json"),
        world.read("home/.codex/config.toml"),
    );
    let listed: Value = serde_json::from_slice(&given(&["--json", "remove"]).stdout).unwrap();
    let in_the_way = listed["in_the_way"].to_string();
    assert!(in_the_way.contains("unset WF_STATE_DIR"), "{listed}");
    let refused = given(&["remove", "--yes"]);
    assert!(!refused.status.success(), "{refused:?}");
    let why = said(&refused);
    assert!(why.contains("unset WF_STATE_DIR"), "{why}");
    assert!(world.private("wf.toml").exists());
    assert_eq!(world.read("home/.claude.json"), claude);
    assert_eq!(world.read("home/.codex/config.toml"), codex);

    world.answers(&["remove", "--yes"]);
    assert!(!world.repo().join(".wf").exists());
    let removed = given(&["remove", "--yes"]);
    assert!(removed.status.success(), "{removed:?}");
}

#[test]
fn a_setup_after_the_repository_got_a_factory_takes_out_the_server_that_would_hide_it() {
    let world = World::new();
    world.set_up_with(MINE);
    let factory = wf::Install::new("theirs", "tools/theirs/Cargo.toml", "theirs").unwrap();
    let project = json!({"mcpServers": {"wf": factory.mcp_entry()}});
    std::fs::write(world.repo().join(".mcp.json"), project.to_string()).unwrap();

    let ran = world.wf_in(&world.repo(), &["setup", "--private"]);
    assert!(ran.status.success(), "{ran:?}");
    let shown = String::from_utf8(ran.stdout).unwrap();
    for file in [".claude.json", ".codex/config.toml"] {
        let line = format!("took it out of {}", world.at("home").join(file).display());
        assert!(shown.contains(&line), "{shown}");
    }
    assert!(!shown.contains("no settings of yours changed"), "{shown}");
    assert_eq!(world.read("home/.claude.json"), CLAUDE_HELD);
    assert_eq!(world.read("home/.codex/config.toml"), CODEX_HELD);
    assert_eq!(
        std::fs::read_to_string(world.private("wf.toml")).unwrap(),
        MINE
    );

    let ran = world.wf_in(&world.repo(), &["setup", "--private"]);
    let shown = String::from_utf8(ran.stdout).unwrap();
    assert!(shown.contains("no settings of yours changed"), "{shown}");
}

#[test]
fn a_private_check_runs_beside_the_repositorys_and_a_name_in_both_is_reported_with_both_files() {
    let world = World::new();
    let shared = world.repo().join("wf.toml");
    std::fs::write(&shared, THEIRS).unwrap();
    world.set_up_with(MINE);
    world.assert_each_app_offers(&world.repo(), &["mine"]);
    world.accepts_the_repositorys_file();
    world.assert_each_app_offers(&world.repo(), &["mine", "theirs"]);
    for check in ["mine", "theirs"] {
        let ran = world.wf_in(&world.repo(), &["run-check", check]);
        assert!(ran.status.success(), "{ran:?}");
    }
    let private = &world.answers(&["status"])["private"];
    assert_eq!(private["file"], json!(world.private("wf.toml")));
    assert_eq!(private["checks"], json!(["mine"]));
    assert_eq!(private["jobs"], json!(["sweep"]));
    assert_eq!(private["tools"], json!(["say"]));
    let shown = String::from_utf8(world.wf_in(&world.repo(), &["status"]).stdout).unwrap();
    assert!(shown.contains("checks mine; jobs sweep"), "{shown}");

    let twice = MINE.replace("check.mine", "check.Theirs");
    std::fs::write(world.private("wf.toml"), twice).unwrap();
    for args in [&["status"][..], &["mcp"], &["setup", "--share"]] {
        let why = world.refuses(args);
        for file in [&shared, &world.private("wf.toml")] {
            assert!(why.contains(file.to_str().unwrap()), "{args:?}: {why}");
        }
        assert!(why.contains("check.Theirs"), "{why}");
    }
    assert!(world.private("wf.toml").exists());

    std::fs::write(world.private("wf.toml"), "format = 1\nx = 1\n").unwrap();
    let why = world.refuses(&["status"]);
    let at = format!("{}:2: ", world.private("wf.toml").display());
    assert!(why.contains(&at), "{why}");
}

#[test]
fn a_share_moves_the_private_file_into_the_repository_and_offers_the_same_tools() {
    for (theirs, starts) in [(None, "format = 1\n"), (Some(THEIRS), THEIRS)] {
        let world = World::new();
        let shared = world.repo().join("wf.toml");
        if let Some(theirs) = theirs {
            std::fs::write(&shared, theirs).unwrap();
            world.accepts_the_repositorys_file();
        }
        world.set_up_with(MINE);
        std::fs::write(world.private("guides/brief.md"), "text\n").unwrap();
        let before = world.offered_in_each_app(&world.repo());
        for tools in &before {
            assert!(tools.iter().any(|tool| tool["name"] == "say"), "{tools:?}");
        }
        assert_eq!(
            world.answers(&["status"])["private"]["guides"],
            json!(["brief"])
        );

        let moved = world.answers(&["setup", "--share"]);
        assert_eq!(moved["waits_for_a_yes"], true);
        assert!(!world.private("wf.toml").exists());
        assert!(!world.private("guides").exists());
        assert!(world.repo().join("guides/brief.md").exists());
        assert!(
            std::fs::read_to_string(&shared)
                .unwrap()
                .starts_with(starts)
        );
        assert_ne!(world.offered_in_each_app(&world.repo()), before);
        world.accepts_the_repositorys_file();
        assert_eq!(world.offered_in_each_app(&world.repo()), before);
        assert_eq!(world.answers(&["status"])["private"], Value::Null);
        assert!(
            world
                .refuses(&["setup", "--share"])
                .contains("no private harness")
        );
    }
}

#[test]
fn a_share_never_makes_the_ready_of_one_file_count_for_the_checks_of_the_other() {
    let mine = format!("{MINE}\n[ready]\ncommand = \"true\"\nremedy = \"sweep\"\n");
    let world = World::new();
    let shared = world.repo().join("wf.toml");
    std::fs::write(&shared, THEIRS).unwrap();
    world.set_up_with(&mine);
    let why = world.refuses(&["setup", "--share"]);
    assert!(why.contains("write ready in each check"), "{why}");
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), THEIRS);
    std::fs::remove_file(&shared).unwrap();
    world.answers(&["setup", "--share"]);
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), mine);
}

#[test]
fn what_setup_cannot_do_whole_changes_nothing() {
    let world = World::new();
    let taken = CODEX_HELD.replace("zed", "wf");
    world.write("home/.codex/config.toml", &taken);
    let why = world.refuses(&["setup", "--private"]);
    assert!(why.contains("rename or remove that server"), "{why}");
    assert_eq!(world.read("home/.codex/config.toml"), taken);
    assert_eq!(world.read("home/.claude.json"), CLAUDE_HELD);
    assert!(!world.repo().join(".wf").exists());
    let elsewhere = world.at("state");
    let why = world.refuses(&[
        "--state-dir",
        elsewhere.to_str().unwrap(),
        "setup",
        "--private",
    ]);
    assert!(why.contains("leave out --state-dir"), "{why}");

    world.answers(&["setup", "--private", "--app", "claude-code"]);
    assert!(world.entry_of_claude_code(&world.repo()).is_some());
    assert_eq!(world.read("home/.codex/config.toml"), taken);
}

#[test]
fn a_chosen_release_is_kept_privately_and_shared_as_the_repositorys_launcher() {
    let world = World::new();
    let archive = "wf-9.8.7-x86_64-unknown-linux-musl.tar.gz";
    world.write("SHA256SUMS", &format!("{}  {archive}\n", "0a".repeat(32)));
    let sums = world.at("SHA256SUMS");
    let pin = ["setup", "--private", "--checksums", sums.to_str().unwrap()];
    assert_eq!(world.answers(&pin)["fetch_first"], true);
    let launcher = || std::fs::read_to_string(world.private("wf.sh")).unwrap();
    let pinned = launcher();
    assert!(pinned.contains("version=9.8.7"), "{pinned}");
    assert!(pinned.contains("sh .wf/private/wf.sh get"), "{pinned}");
    let preview = world.answers(&["remove", "--machine"]);
    assert!(
        preview["repositories"][0]
            .as_str()
            .unwrap()
            .ends_with("sh .wf/private/wf.sh remove --yes"),
        "{preview}"
    );
    world.answers(&["setup", "--private"]);
    assert_eq!(launcher(), pinned);
    world.answers(&["setup", "--share"]);
    let shared = std::fs::read_to_string(world.repo().join("wf.sh")).unwrap();
    std::fs::remove_file(world.repo().join("wf.sh")).unwrap();
    world.answers(&["write-launcher", sums.to_str().unwrap()]);
    assert_eq!(
        std::fs::read_to_string(world.repo().join("wf.sh")).unwrap(),
        shared
    );
}

#[test]
fn removing_wf_from_the_machine_leaves_both_private_harnesses_in_place() {
    let world = World::new();
    world.set_up_with(MINE);
    world.answers_in(&world.at("other"), &["setup", "--private"]);
    let removed = world
        .command(env!("CARGO_BIN_EXE_wf-without-guides"), world.dir.path())
        .env("XDG_CACHE_HOME", world.at("home/.cache"))
        .env_remove("WF_GITHUB_FILE")
        .env_remove("WF_USAGE_FILE")
        .args(["remove", "--machine", "--yes"])
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&removed.stdout);
    assert!(removed.status.success(), "{removed:?}");
    let commands: Vec<_> = shown
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("cd "))
        .collect();
    assert_eq!(commands.len(), 2, "{shown}");
    assert_eq!(world.read("home/.claude.json"), CLAUDE_HELD);
    assert_eq!(world.read("home/.codex/config.toml"), CODEX_HELD);
    assert!(!world.at("home/.codex/wf-private.sh").exists());
    assert_eq!(
        std::fs::read_to_string(world.private("wf.toml")).unwrap(),
        MINE
    );
    assert!(world.at("other/.wf/private/wf.toml").is_file());
    for command in commands {
        let ran = world
            .command("sh", world.dir.path())
            .env("PATH", "/usr/bin:/bin")
            .args(["-c", command])
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }
    assert!(!world.repo().join(".wf").exists());
    assert!(!world.at("other/.wf").exists());
}

const PACKAGE: &str =
    r#"{"scripts": {"lint": "eslint .", "test": "jest", "typecheck": "tsc", "build": "tsup"}}"#;

impl World {
    fn with_a_document_for_an_area() -> World {
        let world = World::new();
        for folder in ["apps/web", "docs"] {
            std::fs::create_dir_all(world.repo().join(folder)).unwrap();
        }
        for (file, text) in [
            ("AGENTS.md", "- `apps/web`: [Layout](docs/layout.md)\n"),
            ("docs/layout.md", "Align labels.\n"),
            ("apps/web/main", ""),
        ] {
            world.commits(file, text);
        }
        world
    }

    fn commits(&self, file: &str, text: &str) {
        std::fs::write(self.repo().join(file), text).unwrap();
        git(&self.repo(), &["add", file]);
        git(&self.repo(), &["commit", "-qm", file]);
    }

    fn private_text(&self) -> String {
        std::fs::read_to_string(self.private("wf.toml")).unwrap()
    }

    fn private_harness(&self) -> harness_file::HarnessFile {
        harness_file::HarnessFile::parse(&self.private_text()).unwrap()
    }

    fn proposed(&self) -> Vec<(u64, String)> {
        let shown = self.answers(&["setup"]);
        let proposals = shown["proposals"].as_array().unwrap().iter();
        proposals
            .map(|it| {
                let named = it.get("command").or(it.get("from")).unwrap();
                let named = named.as_str().unwrap().to_owned();
                (it["number"].as_u64().unwrap(), named)
            })
            .collect()
    }
}

fn numbered(names: &[&str]) -> Vec<(u64, String)> {
    (1..)
        .zip(names.iter().map(|name| (*name).to_owned()))
        .collect()
}

#[test]
fn accepted_proposals_are_written_privately_and_the_others_shown_are_kept_as_declined() {
    let world = World::with_a_document_for_an_area();
    let before = world.git_status();
    let why = world.refuses(&["setup", "--private", "--accept", "1,9"]);
    assert!(why.contains("no proposal 9"), "{why}");
    let why = world.refuses(&["setup", "--private", "--all"]);
    assert!(why.contains("run setup --all to see them"), "{why}");
    world.refuses(&["setup", "--share", "--accept", "1"]);
    assert_eq!(world.git_status(), before);
    assert_eq!(world.read("home/.claude.json"), CLAUDE_HELD);

    assert_eq!(world.proposed(), numbered(&["docs/layout.md"]));
    world.answers(&["setup", "--private", "--accept", "1"]);
    let new: Vec<String> = world.git_status().difference(&before).cloned().collect();
    assert_eq!(new, ["!! .wf/"]);
    let guide = std::fs::read_to_string(world.private("guides/read-docs-layout-md.md")).unwrap();
    assert!(guide.contains("from = \"docs/layout.md\""), "{guide}");
    let private = &world.answers(&["status"])["private"];
    assert_eq!(private["guides"], json!(["read-docs-layout-md"]));

    world.commits("package.json", PACKAGE);
    let commands = [
        "npm run lint",
        "npm run typecheck",
        "npm run test",
        "npm run build",
    ];
    assert_eq!(world.proposed(), numbered(&commands));
    let set_up = world.answers(&["setup", "--private", "--accept", "1,4"]);
    assert_eq!(set_up["wrote"]["accepted"].as_array().unwrap().len(), 2);
    let read = world.private_harness();
    let checks: Vec<&str> = read.checks.iter().map(|it| it.name.as_str()).collect();
    let jobs: Vec<&str> = read.jobs.iter().map(|it| it.name.as_str()).collect();
    assert_eq!((checks, jobs), (vec!["lint"], vec!["build"]));
    assert_eq!(read.declined, commands[1..3]);
    world.assert_each_app_offers(&world.repo(), &["lint"]);
    assert!(before.is_subset(&world.git_status()));
    assert_eq!(world.git_status().len(), before.len() + 1);

    let again = world.answers(&["setup"]);
    assert_eq!(again["proposals"], json!([]));
    assert_eq!(
        (&again["in_the_file"], &again["declined"]),
        (&json!(3), &json!(2))
    );
    assert_eq!(again["private_file"], json!(world.private("wf.toml")));
}

#[test]
fn a_later_choice_takes_the_numbers_setup_shows_and_adds_below_what_is_there() {
    let world = World::with_a_document_for_an_area();
    world.commits("package.json", PACKAGE);
    let broken = "format = 1\nx = 1\n";
    world.set_up_with(broken);
    let at = format!("{}:2: ", world.private("wf.toml").display());
    for args in [&["setup"][..], &["setup", "--private", "--accept", "1"]] {
        let why = world.refuses(args);
        assert!(why.contains(&at), "{args:?}: {why}");
    }
    assert_eq!(world.private_text(), broken);
    std::fs::write(world.private("wf.toml"), MINE).unwrap();

    let shared = "format = 1\n\n[check.test]\ncommand = \"npm run lint\"\ntime = \"1m\"\n";
    world.commits("wf.toml", shared);
    let tree = world.at("tree");
    git(
        &world.repo(),
        &["worktree", "add", "-q", tree.to_str().unwrap()],
    );
    let left = [
        "npm run typecheck",
        "npm run test",
        "npm run build",
        "docs/layout.md",
    ];
    assert_eq!(world.proposed(), numbered(&left));
    world.answers_in(&tree, &["setup", "--private", "--accept", "2"]);
    assert!(world.private_text().starts_with(MINE));
    let read = world.private_harness();
    let added = read.checks.iter().find(|check| check.name != "mine");
    let added = added.unwrap();
    assert_eq!(added.runs.command.words(), ["npm", "run", "test"]);
    assert_ne!(
        added.name, "test",
        "the shared file has a check of that name"
    );
    assert_eq!(read.declined.len(), 3);
    assert_eq!(world.proposed(), []);
    assert!(!tree.join(".wf").exists());
    assert_eq!(world.read("it's a repo/wf.toml"), shared);
}

#[test]
fn a_private_choice_never_follows_a_link_into_a_checkout() {
    let world = World::new();
    world.commits("package.json", PACKAGE);
    let tracked = "format = 1\n";
    world.commits("wf.toml", tracked);
    for folder in ["guides", "tools/private/guides"] {
        std::fs::create_dir_all(world.repo().join(folder)).unwrap();
    }
    world.commits("guides/brief.md", "text\n");
    world.commits("tools/private/wf.toml", tracked);
    let state = world.repo().join(".wf");
    for (link, to) in [
        (".wf/private/wf.toml", "../../wf.toml"),
        (".wf/private/guides", "../../guides"),
        (".wf/private", "../tools/private"),
        (".wf", "tools"),
    ] {
        let link = world.repo().join(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(to, &link).unwrap();
        let before = world.git_status();
        let why = world.refuses(&["setup", "--private", "--accept", "1"]);
        assert!(why.contains("through a symbolic link"), "{why}");
        assert_eq!(world.git_status(), before, "{to}");
        for file in ["wf.toml", "tools/private/wf.toml"] {
            let text = std::fs::read_to_string(world.repo().join(file)).unwrap();
            assert_eq!(text, tracked, "{to}");
        }
        assert_eq!(world.read("home/.claude.json"), CLAUDE_HELD);
        std::fs::remove_file(&link).unwrap();
        if state.exists() {
            std::fs::remove_dir_all(&state).unwrap();
        }
    }

    std::fs::create_dir(world.at("kept")).unwrap();
    std::os::unix::fs::symlink(world.at("kept"), &state).unwrap();
    world.answers(&["setup", "--private", "--accept", "1"]);
    assert!(world.read("kept/private/wf.toml").contains("[check.lint]"));
}

#[test]
fn a_private_choice_is_shared_with_a_file_that_declines_something_already() {
    let world = World::new();
    world.commits("package.json", PACKAGE);
    let theirs = "format = 1\n\n[setup]\ndeclined = [\"npm run lint\"]\n";
    world.commits("wf.toml", theirs);
    world.answers(&["setup", "--private", "--accept", "1"]);
    assert_eq!(
        world.private_harness().declined,
        ["npm run test", "npm run build"]
    );
    world.answers(&["setup", "--share"]);
    let shared = world.read("it's a repo/wf.toml");
    let read = harness_file::HarnessFile::parse(&shared).unwrap();
    assert_eq!(
        read.declined,
        ["npm run lint", "npm run test", "npm run build"]
    );
    let checks: Vec<_> = read
        .checks
        .iter()
        .map(|it| it.runs.command.words())
        .collect();
    assert_eq!(checks, [["npm", "run", "typecheck"]]);
    assert!(!world.private("wf.toml").exists());
    assert_eq!(world.proposed(), []);
}
