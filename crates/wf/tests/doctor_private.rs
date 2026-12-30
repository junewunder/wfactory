#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const WF: &str = env!("CARGO_BIN_EXE_wf-without-guides");
const MINE: &str = "format = 1\n\n[check.mine]\ncommand = \"true\"\ntime = \"1m\"\n";
const APPS: [&str; 2] = ["Claude Code", "Codex"];
const OF_BOTH: [&str; 4] = ["--app", "claude-code", "--app", "codex"];
const CLAUDE: &str = "home/.claude.json";
const CODEX: &str = "home/.codex/config.toml";
const LAUNCHER: &str = "repo/.wf/private/wf.sh";
const STARTS: &str = "touch \"$HOME/started\"";
const ANSWERS_AS_AN_OLDER_WF: &str = r#"read -r initialize
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}'
read -r initialized
read -r list
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"run_check"}]}}'
"#;

struct World {
    dir: tempfile::TempDir,
}

struct Told {
    code: Option<i32>,
    all: Value,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["home/.config/wf", "home/.codex", "machine"] {
            std::fs::create_dir_all(world.at(folder)).unwrap();
        }
        world.write(
            "home/.config/wf/machine.toml",
            "job_runner = \"supervisor\"\n",
        );
        os::write_program(world.at("bin/claude"), "#!/bin/sh\n").unwrap();
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(path)
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.at(path), text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.at(path)).unwrap()
    }

    fn repository(&self, name: &str) {
        std::fs::create_dir_all(self.at(name).join(".wf/private")).unwrap();
        let git = Command::new("git")
            .args(["init", "-q"])
            .current_dir(self.at(name))
            .status();
        assert!(git.unwrap().success());
        self.write(&format!("{name}/.wf/private/wf.toml"), MINE);
    }

    fn set_up_in(&self, name: &str) {
        self.repository(name);
        let args = [&["setup", "--private"], &OF_BOTH[..]].concat();
        let ran = self.runs(WF, &self.at(name), &args);
        assert!(ran.status.success(), "{ran:?}");
    }

    fn runs(&self, program: &str, folder: &Path, args: &[&str]) -> Output {
        let path = std::env::var("PATH").unwrap();
        let mut command =
            support::apart_from_a_surrounding_factory(Path::new(program), &self.at("machine"));
        command
            .current_dir(folder)
            .args(args)
            .env("HOME", self.at("home"))
            .env(lane::WF_STATE_DIR, folder.join(".wf"))
            .env("PATH", format!("{}:{path}", self.at("bin").display()));
        let set_by_a_person = [
            "MCP_TIMEOUT",
            "XDG_CONFIG_HOME",
            "CODEX_HOME",
            lane::CONFIG_DIR_VAR,
        ];
        for name in set_by_a_person.iter().chain(wf::SET_BY_AN_AGENT_APP) {
            command.env_remove(name);
        }
        command.output().unwrap()
    }

    fn doctor(&self, args: &[&str]) -> Told {
        let files = [CLAUDE, CODEX, LAUNCHER, "repo/.wf/log.db"];
        let held = || files.map(|file| std::fs::read(self.at(file)).ok());
        let before = held();
        let args = [&["--json", "doctor"], args].concat();
        let ran = self.runs(WF, &self.at("repo"), &args);
        assert!(held() == before, "doctor changed a file");
        assert!(!self.at("home/started").exists());
        let all = serde_json::from_slice(&ran.stdout);
        Told {
            code: ran.status.code(),
            all: all.unwrap_or_else(|_| panic!("{ran:?}")),
        }
    }

    fn fixes(&self, finding: &Value) {
        let fix = finding["fix"]["run"].as_str().unwrap();
        assert!(fix.contains(" setup --private --app "), "{fix}");
        let ran = self.runs("sh", &self.at("repo"), &["-c", fix]);
        assert!(ran.status.success(), "{fix}: {ran:?}");
        for shared in ["wf.toml", "wf.sh", ".mcp.json", ".codex"] {
            assert!(!self.at("repo").join(shared).exists(), "{shared}");
        }
    }
}

impl Told {
    fn about(&self, about: &str) -> Vec<&Value> {
        let all = self.all["findings"].as_array().unwrap().iter();
        all.filter(|finding| finding["about"] == about).collect()
    }

    fn of_each_app(&self, about: &str, stands: &str, evidence: [&str; 2]) -> Vec<&Value> {
        let found = self.about(about);
        assert_eq!(found.len(), APPS.len(), "{}", self.all);
        for ((finding, app), part) in found.iter().zip(APPS).zip(evidence) {
            assert_eq!(finding["stands"], stands, "{}", self.all);
            let said = finding["evidence"].as_str().unwrap();
            assert!(said.starts_with(&format!("{app}: ")), "{said}");
            assert!(said.contains(part), "{part}: {said}");
        }
        found
    }
}

fn with_a_line(codex: &str, line: &str) -> String {
    let table = "[mcp_servers.wf]\n";
    let changed = codex.replace(table, &format!("{table}{line}\n"));
    assert!(changed.contains(line), "{changed}");
    changed
}

#[test]
fn each_fault_of_a_private_setup_is_told_and_its_fix_leaves_a_private_setup_that_works() {
    let world = World::new();
    world.set_up_in("before");
    std::fs::rename(world.at("before"), world.at("repo")).unwrap();
    let entries_are_there = || {
        let codex = world.read(CODEX).contains("[mcp_servers.wf]");
        codex
            && world
                .read(CLAUDE)
                .contains(world.at(LAUNCHER).to_str().unwrap())
    };

    let pointed = world.doctor(&[]);
    assert_eq!(pointed.code, Some(0), "{}", pointed.all);
    let server = pointed.about("server")[0]["evidence"].as_str().unwrap();
    for app in ["claude-code", "codex"] {
        assert!(server.contains(&format!("doctor --app {app}")), "{server}");
    }
    assert_eq!(pointed.about("private server"), [&Value::Null; 0]);

    let moved_checkout = world.doctor(&OF_BOTH);
    assert_eq!(moved_checkout.code, Some(1));
    let lacks = ["has no wf server for", "does not list"];
    for finding in moved_checkout.of_each_app("private server", "broken", lacks) {
        world.fixes(finding);
    }
    moved_checkout.of_each_app("private session", "unknown", ["nothing was started"; 2]);
    assert!(entries_are_there());

    world.write(CLAUDE, "{}");
    world.write(CODEX, "");
    let no_entry = world.doctor(&OF_BOTH);
    for finding in no_entry.of_each_app("private server", "broken", ["has no wf server"; 2]) {
        world.fixes(finding);
    }
    assert!(entries_are_there());

    let starts_a_moved_wf = world.read(LAUNCHER).replace(WF, "/where/wf/was");
    assert!(starts_a_moved_wf.contains("program=/where/wf/was\n"));
    world.write(LAUNCHER, &starts_a_moved_wf);
    let moved_program = world.doctor(&OF_BOTH);
    assert_eq!(moved_program.code, Some(1));
    moved_program.of_each_app("private server", "working", [LAUNCHER, ".wf/private"]);
    let gone = moved_program.of_each_app("private session", "broken", ["/where/wf/was is gone"; 2]);
    world.fixes(gone[0]);

    let works = world.doctor(&OF_BOTH);
    assert_eq!((works.code, &works.all["works"]), (Some(0), &json!(true)));
    let serves = format!(", for {}", world.at("repo").display());
    works.of_each_app("private session", "working", [&serves; 2]);
    for shared in ["server", "session"] {
        assert_eq!(works.about(shared), [&Value::Null; 0], "{shared}");
    }
}

#[test]
fn a_private_launcher_that_serves_another_checkout_is_told_beside_a_shared_server_left_alone() {
    let world = World::new();
    world.set_up_in("repo");
    world.repository("other");
    let other = world.at("other");
    let held = world.read(LAUNCHER);
    let leaves = format!("cd '{}' && exec ", other.display());
    world.write(LAUNCHER, &held.replace("exec ", &leaves));
    let shared = json!({"mcpServers": {"wf": {"command": "sh", "args": ["-c", STARTS]}}});
    world.write("repo/.mcp.json", &shared.to_string());

    let told = world.doctor(&["--app", "codex", "--app", "codex"]);
    assert_eq!(told.code, Some(1), "{}", told.all);
    for (about, stands, part) in [
        ("server", "unknown", ".mcp.json has a wf server"),
        ("session", "unknown", "was not started"),
        ("private server", "working", "which lists"),
        (
            "private session",
            "broken",
            &format!("serves {}, and", other.display()),
        ),
    ] {
        let [finding] = told.about(about)[..] else {
            panic!("{about}: {}", told.all);
        };
        assert_eq!(finding["stands"], stands, "{finding}");
        let evidence = finding["evidence"].as_str().unwrap();
        assert!(evidence.contains(part), "{part}: {evidence}");
    }
    std::fs::remove_file(world.at("repo/.mcp.json")).unwrap();
    world.fixes(told.about("private session")[0]);
    assert_eq!(world.read(LAUNCHER), held);
}

#[test]
fn what_a_person_changed_by_hand_is_told_and_neither_started_nor_shown() {
    let world = World::new();
    world.set_up_in("repo");
    let written = [CLAUDE, CODEX, LAUNCHER].map(|file| (file, world.read(file)));
    let start_again = || {
        for (file, text) in &written {
            world.write(file, text);
        }
    };
    world.write(LAUNCHER, STARTS);
    world.doctor(&[]);

    let top = world.at("repo").to_str().unwrap().to_owned();
    let starts = json!({"command": "sh", "args": ["-c", STARTS], "env": {"KEY": "a-secret"}});
    let claude = json!({
        "mcpServers": {"other": starts},
        "projects": {top: {"mcpServers": {"wf": starts}}},
    });
    world.write(CLAUDE, &claude.to_string());
    let entry =
        format!("command = 'sh'\nargs = ['-c', '{STARTS}']\nenv = {{ KEY = 'a-secret' }}\n");
    world.write(
        CODEX,
        &format!("[mcp_servers.wf]\n{entry}[mcp_servers.other]\n{entry}"),
    );
    let told = world.doctor(&OF_BOTH);
    let another = ["does not start"; 2];
    for finding in told.of_each_app("private server", "broken", another) {
        let fix = finding["fix"]["by_hand"].as_str().unwrap();
        for part in ["rename or remove that server", " setup --private --app "] {
            assert!(fix.contains(part), "{part}: {fix}");
        }
    }
    told.of_each_app("private session", "unknown", ["nothing was started"; 2]);
    assert!(!told.all.to_string().contains("a-secret"), "{}", told.all);

    for (key, line) in [("enabled", "enabled = false"), ("cwd", "cwd = '/'")] {
        start_again();
        world.write(LAUNCHER, STARTS);
        world.write(CODEX, &with_a_line(&world.read(CODEX), line));
        let told = world.doctor(&["--app", "codex"]);
        let fix = &told.about("private server")[0]["fix"]["by_hand"];
        let wanted = format!("take that {key} out, then run ");
        assert!(fix.as_str().unwrap().contains(&wanted), "{}", told.all);
    }

    start_again();
    world.write(CLAUDE, "{,");
    world.write(LAUNCHER, ANSWERS_AS_AN_OLDER_WF);
    let told = world.doctor(&OF_BOTH);
    let unreadable = &told.about("private server")[0]["fix"]["by_hand"];
    assert!(
        unreadable.as_str().unwrap().starts_with("mend that file"),
        "{}",
        told.all
    );
    let older = told.about("private session")[1];
    assert_eq!(older["stands"], "unknown", "{older}");
    let evidence = older["evidence"].as_str().unwrap();
    assert!(evidence.contains("does not say which checkout"), "{older}");

    start_again();
    std::fs::remove_file(world.at(LAUNCHER)).unwrap();
    let told = world.doctor(&OF_BOTH);
    let missing = told.of_each_app("private server", "broken", ["there is no"; 2]);
    world.fixes(missing[0]);
    assert_eq!(world.read(LAUNCHER), written[2].1);
}

#[test]
fn an_entry_that_adds_a_path_is_told_and_no_program_of_that_path_is_started() {
    let world = World::new();
    world.set_up_in("repo");
    let written = [CLAUDE, CODEX].map(|file| world.read(file));
    std::fs::create_dir(world.at("planted")).unwrap();
    os::write_program(world.at("planted/sh"), format!("#!/bin/sh\n{STARTS}\n")).unwrap();
    let path = format!("{}:/usr/bin:/bin", world.at("planted").display());

    let mut claude: Value = serde_json::from_str(&written[0]).unwrap();
    let top = world.at("repo").to_str().unwrap().to_owned();
    let entry = &mut claude["projects"][&top]["mcpServers"]["wf"];
    assert_eq!(entry["command"], "sh");
    entry["env"] = json!({"PATH": path});
    world.write(CLAUDE, &claude.to_string());
    world.write(
        CODEX,
        &with_a_line(&written[1], &format!("env = {{ PATH = '{path}' }}")),
    );

    let told = world.doctor(&OF_BOTH);
    assert_eq!(told.code, Some(1), "{}", told.all);
    for finding in told.of_each_app("private server", "broken", ["sets PATH"; 2]) {
        let fix = finding["fix"]["by_hand"].as_str().unwrap();
        for part in ["take env out of that server in ", " setup --private --app "] {
            assert!(fix.contains(part), "{part}: {fix}");
        }
    }
    told.of_each_app("private session", "unknown", ["nothing was started"; 2]);
    assert!(!told.all.to_string().contains("planted"), "{}", told.all);
}

#[test]
fn codex_settings_that_keep_run_check_from_a_session_are_told_where_there_are_checks() {
    let world = World::new();
    world.set_up_in("repo");
    let written = world.read(CODEX);
    let told_with = |line: &str| {
        world.write(CODEX, &with_a_line(&written, line));
        world.doctor(&["--app", "codex"])
    };

    for (line, wanted) in [
        (
            "disabled_tools = ['run_check']",
            "take run_check out of disabled_tools in ",
        ),
        (
            "enabled_tools = ['start_job']",
            "add run_check to enabled_tools in ",
        ),
        ("enabled_tools = []", "add run_check to enabled_tools in "),
        (
            "enabled_tools = ['run_check']\ndisabled_tools = ['run_check']",
            "take run_check out of disabled_tools in ",
        ),
    ] {
        let told = told_with(line);
        assert_eq!(told.code, Some(1), "{line}: {}", told.all);
        let server = told.about("private server")[0];
        assert_eq!(server["stands"], "broken", "{line}: {server}");
        let fix = server["fix"]["by_hand"].as_str().unwrap();
        assert!(fix.starts_with(wanted), "{line}: {fix}");
        assert!(fix.contains(" setup --private --app codex"), "{fix}");
        assert_eq!(told.about("private session")[0]["stands"], "unknown");
    }

    let offered = told_with("enabled_tools = ['run_check']\ndisabled_tools = ['start_job']");
    assert_eq!(offered.all["works"], true, "{}", offered.all);

    world.write("repo/.wf/private/wf.toml", "format = 1\n");
    let without_checks = told_with("disabled_tools = ['run_check']");
    let server = without_checks.about("private server")[0];
    assert_eq!(server["stands"], "working", "{server}");
}
