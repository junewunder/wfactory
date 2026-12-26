#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::command_in_world;

const OTHER_TOOL: &str =
    "{\n    \"mcpServers\": { \"other\": {\"command\": \"other-tool\", \"args\": []} }\n}";
const FILES_OF_OTHER_TOOLS: [(&str, &str); 6] = [
    (".mcp.json", OTHER_TOOL),
    (".cursor/mcp.json", OTHER_TOOL),
    (
        ".claude/settings.json",
        "{\"permissions\":{\"allow\":[\"Bash(ls:*)\"]},\n \"hooks\": {\"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"other-tool stop\"}]}]}}",
    ),
    (
        "opencode.jsonc",
        "{\n\t// the other tool\n\t\"mcp\": {\"other\": {\"type\": \"local\", \"command\": [\"other-tool\"]},},\n}\n",
    ),
    (
        ".gemini/settings.json",
        "{\"theme\": \"dark\", \"mcpServers\": {\"other\": {\"command\": \"other-tool\"}}}\n",
    ),
    (
        ".codex/config.toml",
        "# the other tool\nmodel = \"m\"\n[mcp_servers.other]\ncommand = \"other-tool\" # it",
    ),
];
const CACHE_OF_THE_MACHINE: &str = concat!(env!("CARGO_TARGET_TMPDIR"), "/cache-of-remove-tests");
const LATER: &str = "2030-01-02T03:04:05Z";
const GITS_OWN_RECORDS: [&str; 3] = [".git/objects", ".git/index", ".git/logs"];

struct World {
    folder: tempfile::TempDir,
    repository: &'static str,
}

type Snapshot = BTreeMap<PathBuf, String>;

fn differing(one: &Snapshot, other: &Snapshot) -> Vec<String> {
    let mut names: Vec<&PathBuf> = one.keys().chain(other.keys()).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter(|name| one.get(*name) != other.get(*name))
        .map(|name| {
            format!(
                "{}: {:?} {:?}",
                name.display(),
                one.get(name),
                other.get(name)
            )
        })
        .collect()
}

fn assert_same(one: &Snapshot, other: &Snapshot, said: &str) {
    let differing = differing(one, other);
    assert!(differing.is_empty(), "{differing:#?}\n{said}");
}

impl World {
    fn new(files: &[(&str, &str)]) -> World {
        let world = World {
            folder: tempfile::tempdir().unwrap(),
            repository: "repository",
        };
        for name in ["machine", "home", "repository/examples/toy"] {
            std::fs::create_dir_all(world.at(name)).unwrap();
        }
        let manifest = ("examples/toy/Cargo.toml", "");
        for (file, text) in files.iter().chain([&manifest]) {
            world.write(file, text);
        }
        world.git(&["init", "-q", "-b", "main"]);
        world.git(&["add", "-A"]);
        world.commit("first");
        world.write("examples/toy/Cargo.toml", "# mine\n");
        world.git(&["stash", "-q"]);
        world.git(&["branch", "mine"]);
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.folder.path().canonicalize().unwrap().join(path)
    }

    fn repository(&self) -> PathBuf {
        self.at(self.repository)
    }

    fn moves_the_repository(&mut self) {
        let former = self.repository();
        self.repository = "moved";
        std::fs::rename(former, self.at("moved")).unwrap();
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.repository().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.repository().join(file)).unwrap()
    }

    fn has(&self, file: &str) -> bool {
        self.repository().join(file).exists()
    }

    fn git_in(&self, folder: &Path, args: &[&str]) -> String {
        let ran = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(folder)
            .env("HOME", self.at("home"))
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.repository(), args)
    }

    fn commit(&self, message: &str) {
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
    }

    fn toy(&self, args: &[&str]) -> Output {
        self.toy_on(&std::env::var("PATH").unwrap(), args)
    }

    fn toy_on(&self, path: &str, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_toy"), &self.at("machine"))
            .args(args)
            .env("PATH", path)
            .current_dir(self.repository())
            .env("HOME", self.at("home"))
            .env("WF_SERVICE_DIR", self.at("machine/services"))
            .env(
                "XDG_CACHE_HOME",
                if args.contains(&"--machine") {
                    self.at("home/.cache")
                } else {
                    PathBuf::from(CACHE_OF_THE_MACHINE)
                },
            )
            .env_remove("WF_GITHUB_FILE")
            .env_remove("WF_USAGE_FILE")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CODEX_HOME")
            .env_remove("OPENCODE_CONFIG_DIR")
            .output()
            .unwrap()
    }

    fn answers(&self, args: &[&str]) -> String {
        let ran = self.toy(args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn refuses(&self, args: &[&str]) -> String {
        let before = self.snapshot();
        let ran = self.toy(args);
        assert!(!ran.status.success(), "{args:?}: {ran:?}");
        assert_same(&self.snapshot(), &before, &format!("{args:?}"));
        assert!(self.has(".wf/state.db"), "{args:?}");
        String::from_utf8(ran.stderr).unwrap()
    }

    fn installs_everything(&self) {
        self.write(
            "../SHA256SUMS",
            &format!(
                "{}  wf-0.2.0-x86_64-unknown-linux-musl.tar.gz\n",
                "a".repeat(64)
            ),
        );
        let help = self.answers(&["mcp", "--help"]);
        let mut every_app = vec!["mcp", "--install"];
        for app in apps_named_in(&help) {
            every_app.extend(["--app", app]);
        }
        assert!(every_app.len() > 8, "{every_app:?}");
        for install in [
            &["install"][..],
            &["mcp", "--install"],
            &every_app,
            &["guards", "install-git-hooks"],
            &["write-launcher", "../SHA256SUMS"],
        ] {
            let before = self.snapshot();
            self.answers(install);
            let is_all_done = install == every_app && self.snapshot() == before;
            assert!(is_all_done || self.snapshot() != before, "{install:?}");
        }
    }

    fn snapshot(&self) -> Snapshot {
        let mut files = BTreeMap::new();
        for top in [self.repository, "home", "machine/factories"] {
            read_all(&self.at(top), &self.repository(), &mut files);
        }
        let asked = ["for-each-ref", "worktree list", "stash list"];
        for args in asked {
            let printed = self.git(&args.split(' ').collect::<Vec<_>>());
            files.insert(PathBuf::from(args), printed);
        }
        files
    }

    fn a_unit_with_a_branch(&self) -> (String, PathBuf) {
        self.answers(&["tracker", "add", "one"]);
        self.answers(&["tracker", "claim", "--holder", "somebody"]);
        let store = store::Store::open_to_read(&self.repository().join(".wf/state.db")).unwrap();
        let owners = tracker::branch_owners(store.sql().unwrap()).unwrap();
        let branch = owners.keys().next().unwrap().clone();
        let tree = self.repository().join(".wf/work/unit-1-a1");
        self.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            &branch,
            tree.to_str().unwrap(),
        ]);
        self.git(&["update-ref", "refs/wf/start/t1", "HEAD"]);
        (branch, tree)
    }

    fn hands_the_unit_back(&self) {
        self.answers(&[
            "tracker",
            "release",
            "1",
            "--attempt",
            "1",
            "--reason",
            "later",
        ]);
    }
}

impl World {
    fn open_store(&self) -> store::Store {
        let state = self.repository().join(".wf/state.db");
        store::Store::open(&state, uuid::Uuid::now_v7()).unwrap()
    }

    fn lands_the_unit_squashed(&self, branch: &str, tree: &Path) {
        std::fs::write(tree.join("landed.txt"), "landed").unwrap();
        self.git_in(tree, &["add", "-A"]);
        self.git_in(tree, &["commit", "-q", "-m", "the work"]);
        let head = self.git(&["rev-parse", branch]).trim().to_owned();
        self.git(&["merge", "-q", "--squash", branch]);
        self.commit("the work, squashed");
        let commit = self.git(&["rev-parse", "HEAD"]).trim().to_owned();
        let mut store = self.open_store();
        let steps = [
            (
                tracker::PULL_REQUEST_STEP,
                json!({}),
                json!({"number": 7, "head": head}),
            ),
            (
                tracker::PULL_REQUEST_LANDED_STEP,
                json!({"number": 7, "commit": commit}),
                json!(commit),
            ),
        ];
        for (seq, (kind, input, result)) in (100..).zip(steps) {
            let sql = store.sql().unwrap();
            sql.execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, ?1, ?2, ?3, 0)",
                rusqlite::params![seq, kind, input.to_string()],
            )
            .unwrap();
            sql.execute(
                "UPDATE effect SET result = ?2, ended_at = 0 WHERE id = ?1",
                rusqlite::params![sql.last_insert_rowid(), result.to_string()],
            )
            .unwrap();
        }
        tracker::Tracker::new(&mut store)
            .finish(tracker::UnitId(1), 1, "landed", LATER.parse().unwrap())
            .unwrap();
    }

    fn keeps_a_copy(&self, files: &[&str], tips: &[String]) -> String {
        let files = files.iter().map(PathBuf::from).collect();
        let before = guards::kept::Before {
            command: String::from("git reset --hard"),
            ..guards::kept::Before::default()
        };
        let now = LATER.parse().unwrap();
        guards::kept::keep(&self.repository(), &files, tips, before, now)
            .unwrap()
            .unwrap()
            .id
    }
}

fn apps_named_in(help: &str) -> Vec<&str> {
    let (_, after) = help.split_once("--app <").unwrap();
    let (_, values) = after.split_once("[possible values: ").unwrap();
    values.split_once(']').unwrap().0.split(", ").collect()
}

fn read_all(folder: &Path, repository: &Path, files: &mut Snapshot) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for path in entries.map(|entry| entry.unwrap().path()) {
        let is_left_out = GITS_OWN_RECORDS
            .iter()
            .chain(&[".wf"])
            .any(|record| path == repository.join(record));
        if is_left_out {
            continue;
        }
        if path.is_dir() {
            read_all(&path, repository, files);
        } else {
            let held = std::fs::read(&path).unwrap();
            files.insert(path, String::from_utf8_lossy(&held).into_owned());
        }
    }
}

#[test]
fn install_followed_by_remove_gives_back_every_file_ref_work_tree_and_stash() {
    for files in [&FILES_OF_OTHER_TOOLS[..], &[]] {
        let world = World::new(files);
        let before = world.snapshot();
        world.installs_everything();
        world.a_unit_with_a_branch();
        world.hands_the_unit_back();
        let installed = world.snapshot();
        let listed = world.answers(&["remove"]);
        assert_same(&world.snapshot(), &installed, &listed);
        assert!(listed.starts_with("would remove:\n"), "{listed}");
        assert!(
            listed.ends_with("--yes removes this\n") && listed.contains("less than 1 MiB"),
            "{listed}"
        );
        let removed = world.answers(&["remove", "--yes"]);
        assert_same(&world.snapshot(), &before, &removed);
        assert!(!world.has(".wf"), "{removed}");
        let again = world.answers(&["remove", "--yes"]);
        assert!(again.starts_with("there is nothing of wf"), "{again}");
        assert!(!world.has(".wf"), "{again}");
    }
}

#[test]
fn a_commit_on_no_other_branch_keeps_everything_until_that_branch_is_given_up_by_name() {
    let world = World::new(&FILES_OF_OTHER_TOOLS);
    let before = world.snapshot();
    world.installs_everything();
    let (branch, tree) = world.a_unit_with_a_branch();
    world.hands_the_unit_back();
    world.git_in(&tree, &["commit", "-q", "--allow-empty", "-m", "unlanded"]);
    let refused = world.refuses(&["remove", "--yes"]);
    assert!(
        refused.contains(&format!("--discard {branch}")),
        "{refused}"
    );
    let listed: Value = serde_json::from_str(&world.answers(&["--json", "remove"])).unwrap();
    assert_eq!(listed["removed"], false);
    assert!(
        listed["in_the_way"][0].as_str().unwrap().contains(&branch),
        "{listed}"
    );
    let unknown = world.refuses(&["remove", "--yes", "--discard", "mine"]);
    assert!(unknown.contains("--discard names mine"), "{unknown}");
    let removed = world.answers(&["remove", "--yes", "--discard", &branch]);
    assert_same(&world.snapshot(), &before, &removed);
}

#[test]
fn a_commit_another_branch_holds_too_is_no_loss_and_a_change_not_committed_is_one() {
    let world = World::new(&[]);
    let (branch, tree) = world.a_unit_with_a_branch();
    world.hands_the_unit_back();
    world.git_in(&tree, &["commit", "-q", "--allow-empty", "-m", "landed"]);
    world.git(&["merge", "-q", "--ff-only", &branch]);
    std::fs::write(tree.join("new.txt"), "new").unwrap();
    let refused = world.refuses(&["remove", "--yes"]);
    assert!(
        refused.contains("1 changed file") && refused.contains(&branch),
        "{refused}"
    );
    std::fs::remove_file(tree.join("new.txt")).unwrap();
    world.answers(&["remove", "--yes"]);
    assert!(!world.has(".wf"));
}

#[test]
fn a_unit_somebody_holds_and_an_open_run_keep_everything() {
    let world = World::new(&[]);
    world.a_unit_with_a_branch();
    let held = world.refuses(&["remove", "--yes"]);
    assert!(held.contains("somebody holds unit 1"), "{held}");
    world.hands_the_unit_back();
    let mut store = world.open_store();
    let up = tracker::Up {
        lanes: Some(1),
        ..tracker::Up::default()
    };
    tracker::Runs::new(&mut store)
        .up(&up, LATER.parse().unwrap())
        .unwrap();
    drop(store);
    let open = world.refuses(&["remove", "--yes"]);
    assert!(open.contains("run 1 is open"), "{open}");
}

#[test]
fn a_file_changed_since_install_loses_only_wfs_lines_and_one_left_empty_goes_if_wf_made_it() {
    let world = World::new(&[]);
    world.installs_everything();
    let changed = world.read(".mcp.json").replacen(
        "\"mcpServers\": {",
        "\"mcpServers\": {\n    \"later\": {\"command\": \"l\"},",
        1,
    );
    world.write(".mcp.json", &changed);
    let respaced = world.read(".claude/settings.json") + "\n\n";
    world.write(".claude/settings.json", &respaced);
    let codex = format!(
        "model = \"m\" # mine\n\n{}",
        world.read(".codex/config.toml")
    );
    world.write(".codex/config.toml", &codex);
    world.answers(&["remove", "--yes"]);
    let left: Value = serde_json::from_str(&world.read(".mcp.json")).unwrap();
    assert_eq!(
        left,
        serde_json::json!({"mcpServers": {"later": {"command": "l"}}})
    );
    assert!(!world.has(".claude"));
    assert_eq!(world.read(".codex/config.toml"), "model = \"m\" # mine\n");
}

#[test]
fn an_empty_settings_file_that_was_there_stays_and_so_does_a_server_wf_did_not_write() {
    let empty = "{ \"mcpServers\": {} }\n";
    let world = World::new(&[(".mcp.json", empty)]);
    world.answers(&["mcp", "--install"]);
    world.write(".mcp.json", &(world.read(".mcp.json") + "\n"));
    world.answers(&["remove", "--yes"]);
    assert!(world.has(".mcp.json"));

    let anothers = "{\"mcpServers\": {\"wf\": {\"command\": \"another\"}}}\n";
    let world = World::new(&[(".mcp.json", anothers)]);
    let listed = world.answers(&["remove", "--yes"]);
    assert!(listed.starts_with("there is nothing"), "{listed}");
    assert_eq!(world.read(".mcp.json"), anothers);
}

#[test]
fn the_harness_stays_unless_asked_for_and_goes_only_once_it_is_committed() {
    let world = World::new(&[
        ("examples/toy/src/main.rs", "fn main() {}\n"),
        ("examples/other.txt", "mine\n"),
    ]);
    world.answers(&["mcp", "--install"]);
    let listed = world.answers(&["remove"]);
    assert!(listed.contains("--with-harness removes it too"), "{listed}");
    world.write("examples/toy/src/new.rs", "");
    let refused = world.refuses(&["remove", "--yes", "--with-harness"]);
    assert!(refused.contains("new.rs is not committed"), "{refused}");
    world.git(&["add", "examples/toy/src"]);
    world.commit("the harness");
    world.answers(&["remove", "--yes", "--with-harness"]);
    assert!(!world.has("examples/toy") && world.has("examples/other.txt"));
}

#[test]
fn a_state_directory_of_another_repository_or_with_no_state_in_it_is_left() {
    let world = World::new(&[]);
    world.answers(&["tracker", "add", "one"]);
    let other = World::new(&[]);
    let state = world.repository().join(".wf");
    let named = |state: &Path, args: &[&str]| {
        command_in_world(env!("CARGO_BIN_EXE_toy"), &world.at("machine"))
            .args(["--state-dir", state.to_str().unwrap(), "remove"])
            .args(args)
            .current_dir(other.repository())
            .env("HOME", other.at("home"))
            .output()
            .unwrap()
    };
    let refused = named(&state, &["--yes"]);
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && said.contains("belongs to the repository"),
        "{refused:?}"
    );
    assert!(state.join("state.db").exists());
    let photos = other.at("home/photos");
    std::fs::create_dir(&photos).unwrap();
    std::fs::write(photos.join("one.png"), "").unwrap();
    let left = named(&photos, &["--yes"]);
    assert!(left.status.success(), "{left:?}");
    assert!(photos.join("one.png").exists());
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads the systemd service that starts at login"
)]
fn the_service_that_starts_at_login_is_stopped_and_disabled_and_its_file_goes() {
    remove_service(&["remove"], false);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads the systemd service that starts at login"
)]
fn machine_removal_stops_the_keeper_and_leaves_the_repository_and_other_services() {
    remove_service(&["remove", "--machine"], true);
}

fn remove_service(args: &[&str], keeps_state: bool) {
    let world = World::new(&[]);
    world.answers(&["tracker", "add", "one"]);
    let state = store::identify(&world.repository().join(".wf/state.db")).unwrap();
    let id = state.id.simple().to_string();
    let keeper = format!("wf-keeper-{}", &id[id.len() - 8..]);
    let unit = world
        .at("machine/services")
        .join(format!("{keeper}.service"));
    std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
    std::fs::write(&unit, "[Service]\n").unwrap();
    let (bin, asked) = (world.at("machine/bin"), world.at("machine/asked"));
    std::fs::create_dir(&bin).unwrap();
    os::write_program(
        bin.join("systemctl"),
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n", asked.display()),
    )
    .unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let other = unit.with_file_name("wf-keeper-unrelated.service");
    std::fs::write(&other, "[Service]\n").unwrap();
    let listed = world.toy_on(&path, args);
    let said = String::from_utf8_lossy(&listed.stdout);
    assert!(
        said.contains(&format!("services: 1\n    {keeper}\n")),
        "{listed:?}"
    );
    assert!(unit.exists());
    assert!(!asked.exists());
    let removed = world.toy_on(&path, &[args, &["--yes"]].concat());
    assert!(removed.status.success(), "{removed:?}");
    assert!(!unit.exists() && other.exists());
    assert_eq!(world.has(".wf"), keeps_state);
    let asked = std::fs::read_to_string(&asked).unwrap();
    for verb in ["stop", "disable"] {
        assert!(
            asked
                .lines()
                .any(|line| line.contains(verb) && line.contains(&keeper)),
            "{asked}"
        );
    }
}

#[test]
fn a_work_tree_that_lost_its_git_or_shuts_a_folder_does_not_cut_the_removal_off() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new(&[]);
    let before = world.snapshot();
    let (branch, tree) = world.a_unit_with_a_branch();
    world.hands_the_unit_back();
    let shut = tree.join("shut");
    std::fs::create_dir(&shut).unwrap();
    std::fs::write(shut.join("file"), "").unwrap();
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o400)).unwrap();
    std::fs::remove_file(tree.join(".git")).unwrap();
    let refused = world.refuses(&["remove", "--yes"]);
    assert!(refused.contains("has lost its .git"), "{refused}");
    let removed = world.answers(&["remove", "--yes", "--discard", &branch]);
    assert_same(&world.snapshot(), &before, &removed);
    assert!(!world.has(".wf"));
}

#[test]
fn an_empty_git_folder_does_not_let_a_clean_parent_checkout_hide_uncommitted_work() {
    let world = World::new(&[(".gitignore", "/.wf/\n")]);
    let (_, tree) = world.a_unit_with_a_branch();
    world.hands_the_unit_back();
    std::fs::remove_file(tree.join(".git")).unwrap();
    std::fs::create_dir(tree.join(".git")).unwrap();
    std::fs::write(tree.join("work"), "uncommitted").unwrap();
    assert!(world.git(&["status", "--porcelain"]).is_empty());

    let refused = world.refuses(&["remove", "--yes"]);
    assert!(refused.contains("has lost its .git"), "{refused}");
    assert!(
        tree.join("work").exists(),
        "keep the work until the owner discards it"
    );
}

#[test]
fn a_landed_units_squashed_branch_goes_and_what_came_after_the_landing_stops_the_removal() {
    let world = World::new(&[]);
    let (branch, tree) = world.a_unit_with_a_branch();
    world.lands_the_unit_squashed(&branch, &tree);

    std::fs::write(tree.join("new.txt"), "new").unwrap();
    let refused = world.refuses(&["remove", "--yes"]);
    assert!(
        refused.contains("1 changed file") && refused.contains(&branch),
        "{refused}"
    );
    assert!(!refused.contains("on no other branch"), "{refused}");

    world.git_in(&tree, &["add", "-A"]);
    world.git_in(&tree, &["commit", "-q", "-m", "after the landing"]);
    let refused = world.refuses(&["remove", "--yes"]);
    assert!(
        refused.contains(&format!("{branch} holds 1 commit that")),
        "{refused}"
    );

    world.git_in(&tree, &["reset", "-q", "--hard", "HEAD^"]);
    world.answers(&["remove", "--yes"]);
    assert!(!world.has(".wf"));
    assert!(!world.git(&["for-each-ref"]).contains(&branch));
}

#[test]
fn a_copy_of_work_a_git_command_discarded_stops_the_removal_until_it_is_given_up() {
    let world = World::new(&[]);
    world.answers(&["tracker", "add", "one"]);
    world.git(&["checkout", "-q", "-b", "gone"]);
    world.commit("only on gone");
    let tip = world.git(&["rev-parse", "HEAD"]).trim().to_owned();
    world.git(&["checkout", "-q", "main"]);
    world.git(&["branch", "-q", "-D", "gone"]);
    world.write("mine.txt", "mine");
    let of_a_file = world.keeps_a_copy(&["mine.txt"], &[]);
    std::fs::remove_file(world.repository().join("mine.txt")).unwrap();
    let of_a_branch = world.keeps_a_copy(&[], &[tip]);
    let main = world.git(&["rev-parse", "main"]).trim().to_owned();
    world.keeps_a_copy(&[], &[main]);

    let refused = world.refuses(&["remove", "--yes"]);
    for (id, holds) in [(&of_a_file, "mine.txt"), (&of_a_branch, "1 commit that")] {
        let line = refused
            .lines()
            .find(|line| line.contains(&format!("--discard refs/wf/kept/{id}")))
            .unwrap_or_else(|| panic!("{refused}"));
        assert!(
            line.contains(holds) && line.contains(&format!("kept restore {id}")),
            "{line}"
        );
    }
    assert_eq!(refused.matches("--discard").count(), 2, "{refused}");

    let names = [of_a_file, of_a_branch].map(|id| format!("refs/wf/kept/{id}"));
    let one = world.refuses(&["remove", "--yes", "--discard", &names[0]]);
    assert!(!one.contains(&names[0]) && one.contains(&names[1]), "{one}");
    world.answers(&[
        "remove",
        "--yes",
        "--discard",
        &names[0],
        "--discard",
        &names[1],
    ]);
    assert!(!world.git(&["for-each-ref"]).contains("refs/wf/"));
}

#[test]
fn a_settings_file_that_held_only_an_older_entry_of_wf_goes() {
    let older =
        "{\"mcpServers\": {\"wf\": {\"command\": \"sh\", \"args\": [\"examples/toy/mcp.sh\"]}}}\n";
    let files = [".mcp.json", ".cursor/mcp.json"];
    let world = World::new(&files.map(|file| (file, older)));
    world.answers(&["mcp", "--install", "--app", "cursor"]);
    for file in files {
        assert_ne!(world.read(file), older, "{file}");
    }
    let removed = world.answers(&["remove", "--yes"]);
    for file in files {
        assert!(!world.has(file), "{file}: {removed}");
    }
}

#[test]
fn a_work_tree_in_a_repository_that_was_moved_stops_the_removal_by_name() {
    let mut world = World::new(&[]);
    let (branch, tree) = world.a_unit_with_a_branch();
    world.hands_the_unit_back();
    std::fs::write(tree.join("new.txt"), "new").unwrap();
    let own = world.repository().join(".wf/own-work/wf/by-hand");
    world.git(&["worktree", "add", "-q", "--detach", own.to_str().unwrap()]);
    world.moves_the_repository();

    let tree = world.repository().join(".wf/work/unit-1-a1");
    let own = world.repository().join(".wf/own-work/wf/by-hand");
    let (named, own) = (tree.to_str().unwrap(), own.to_str().unwrap());
    let refused = world.refuses(&["remove", "--yes"]);
    for path in [named, own] {
        assert!(refused.contains(&format!("--discard {path}")), "{refused}");
    }
    let one = world.refuses(&["remove", "--yes", "--discard", named]);
    assert!(!one.contains(named) && one.contains(own), "{one}");
    world.answers(&["remove", "--yes", "--discard", named, "--discard", own]);
    assert!(!world.has(".wf"));
    assert_eq!(world.git(&["worktree", "list"]).lines().count(), 1);
    assert!(!world.git(&["for-each-ref"]).contains(&branch));
}

#[test]
fn a_moved_work_tree_git_was_told_of_again_is_compared_with_its_commits() {
    let mut world = World::new(&[]);
    let (_, tree) = world.a_unit_with_a_branch();
    world.hands_the_unit_back();
    std::fs::write(tree.join("new.txt"), "new").unwrap();
    world.moves_the_repository();
    let tree = world.repository().join(".wf/work/unit-1-a1");
    world.git(&["worktree", "repair", tree.to_str().unwrap()]);
    let refused = world.refuses(&["remove", "--yes"]);
    assert!(refused.contains("1 changed file"), "{refused}");
    std::fs::remove_file(tree.join("new.txt")).unwrap();
    world.answers(&["remove", "--yes"]);
    assert!(!world.has(".wf"));
}

#[test]
fn a_work_tree_whose_record_git_pruned_stops_the_removal_by_name() {
    let world = World::new(&[]);
    let (_, tree) = world.a_unit_with_a_branch();
    world.hands_the_unit_back();
    std::fs::remove_dir_all(world.repository().join(".git/worktrees")).unwrap();
    let named = tree.to_str().unwrap();
    let refused = world.refuses(&["remove", "--yes"]);
    assert!(refused.contains(&format!("--discard {named}")), "{refused}");
    world.answers(&["remove", "--yes", "--discard", named]);
    assert!(!world.has(".wf"));
}
