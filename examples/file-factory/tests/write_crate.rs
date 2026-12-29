#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world, in_a_terminal};

const PLAIN_WF: &str = env!("CARGO_BIN_EXE_plain-wf");
const THE_CRATE: &str = env!("CARGO_BIN_EXE_file-factory");
const REPOSITORY: &str = "https://github.com/junewunder/wfactory";
const FILE: &str = r#"format = 1

[check.lint]
command = "test ! -e broken"
time = "1m"

[job.sweep]
command = "true"
time = "1m"
"#;
const ONE_MORE_CHECK: &str = "\n[check.types]\ncommand = \"true\"\ntime = \"1m\"\n";
const STARTS_PLAIN_WF: &str = r#"{
  "mcpServers": {
    "zed": { "command": "z" },
    "wf": { "command": "sh", "args": ["wf.sh", "mcp"] }
  }
}
"#;

struct World {
    dir: tempfile::TempDir,
    repo: PathBuf,
}

impl World {
    fn holding(files: &[(&str, &str)]) -> World {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let world = World { dir, repo };
        world.git(&["init", "-q", "-b", "main"]);
        world.put(".gitignore", ".wf/\n");
        for (file, text) in files {
            world.put(file, text);
        }
        world.git(&["add", "."]);
        world.git(&["commit", "-qm", "first"]);
        world
    }

    fn ready() -> World {
        World::holding(&[("wf.toml", FILE), (".mcp.json", STARTS_PLAIN_WF)])
    }

    fn with_guides() -> World {
        World::holding(&[("wf.toml", "format = 1\nguides = true\n")])
    }

    fn a_person_accepts_the_file(&self) {
        let trusted = in_a_terminal(self.command(PLAIN_WF, &["trust"]), "yes").unwrap();
        assert_eq!(trusted.code, Some(0), "{}", trusted.shown);
    }

    fn put(&self, file: &str, text: &str) {
        std::fs::write(self.repo.join(file), text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.repo.join(file)).unwrap()
    }

    fn git(&self, args: &[&str]) {
        let ran = Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
    }

    fn command(&self, program: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(program, self.dir.path());
        command.args(args).current_dir(&self.repo);
        let of_a_session = [
            "WF_STATE_DIR",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
        ];
        for name in of_a_session.iter().chain(wf::SET_BY_AN_AGENT_APP) {
            command.env_remove(name);
        }
        command
    }

    fn run(&self, program: &str, args: &[&str]) -> Output {
        let mut command = self.command(program, args);
        command.stdin(Stdio::null()).output().unwrap()
    }

    fn redirected(&self, mut command: Command, remote: &Path) -> Command {
        command
            .env("CARGO_NET_GIT_FETCH_WITH_CLI", "true")
            .env("GIT_CONFIG_COUNT", "1")
            .env(
                "GIT_CONFIG_KEY_0",
                format!("url.file://{}.insteadOf", remote.display()),
            )
            .env("GIT_CONFIG_VALUE_0", REPOSITORY);
        command
    }

    fn checks_the_pin(&self, told: &Value, remote: &Path) -> Output {
        let check = told["check_before_commit"].as_str().unwrap();
        let caches = self.dir.path().join("caches");
        std::fs::create_dir_all(&caches).unwrap();
        let before = files_under(&caches).len();
        let mut shell = self.redirected(self.command("sh", &["-c", check]), remote);
        shell
            .env("RUSTUP_HOME", tool_home("RUSTUP_HOME", ".rustup"))
            .env("CARGO_HOME", self.dir.path().join("not-this-cache"))
            .env("TMPDIR", &caches);
        let ran = shell.stdin(Stdio::null()).output().unwrap();
        assert!(files_under(&caches).len() > before, "{}", said(&ran));
        assert!(!self.dir.path().join("not-this-cache").exists());
        ran
    }

    fn head(&self) -> String {
        let ran = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&self.repo)
            .output()
            .unwrap();
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn json(&self, program: &str, args: &[&str]) -> Value {
        let ran = self.run(program, &[&["--json"], args].concat());
        assert!(ran.status.success(), "{args:?}: {}", said(&ran));
        serde_json::from_slice(&ran.stdout).unwrap()
    }

    fn writes_the_crate(&self) -> Value {
        self.json(PLAIN_WF, &["write-crate", "sample"])
    }

    fn refuses_and_writes_nothing(&self, name: &str) -> String {
        let before = files_under(&self.repo);
        let refused = self.run(PLAIN_WF, &["write-crate", name]);
        assert!(!refused.status.success(), "{}", said(&refused));
        assert_eq!(files_under(&self.repo), before);
        said(&refused)
    }

    fn session(&self, command: Command) -> Mcp {
        Mcp::started(command)
    }

    fn tools_of(&self, program: &str) -> Vec<Value> {
        self.session(self.command(program, &["mcp"])).tools()
    }
}

fn tool_home(variable: &str, default: &str) -> PathBuf {
    std::env::var_os(variable).map_or_else(
        || PathBuf::from(std::env::var_os("HOME").unwrap()).join(default),
        PathBuf::from,
    )
}

fn files_under(top: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut unread = vec![top.to_owned()];
    while let Some(folder) = unread.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_symlink() || path.is_file() {
                let held = std::fs::read(&path).unwrap_or_default();
                files.insert(path, held);
            } else if path.is_dir() && path.file_name().is_some_and(|name| name != ".git") {
                files.insert(path.clone(), Vec::new());
                unread.push(path);
            }
        }
    }
    files
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    fn started(mut command: Command) -> Mcp {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut mcp = Mcp {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        mcp.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        mcp
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        let asked = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.stdin, "{asked}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let mut reply: Value =
            serde_json::from_str(&line).unwrap_or_else(|_| panic!("{method}: {line:?}"));
        reply["result"].take()
    }

    fn tools(&mut self) -> Vec<Value> {
        let mut listed = self.request("tools/list", &json!({}));
        serde_json::from_value(listed["tools"].take()).unwrap()
    }

    fn call(&mut self, tool: &str, arguments: &Value) -> String {
        let result = self.request("tools/call", &json!({"name": tool, "arguments": arguments}));
        assert_eq!(result["isError"], false, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn choices(tools: &[Value], tool: &str, argument: &str) -> Vec<String> {
    let found = tools.iter().find(|offered| offered["name"] == tool);
    let found = found.unwrap_or_else(|| panic!("no {tool} in {tools:?}"));
    let choices = &found["inputSchema"]["properties"][argument]["enum"];
    serde_json::from_value(choices.clone()).unwrap()
}

#[test]
fn a_session_is_offered_the_same_before_and_after_and_a_check_added_to_the_file_later() {
    let world = World::ready();
    world.a_person_accepts_the_file();
    let ran = world.run(PLAIN_WF, &["run-check", "lint"]);
    assert!(ran.status.success(), "{}", said(&ran));
    let before = world.tools_of(PLAIN_WF);
    assert!(choices(&before, "run_check", "check").contains(&String::from("lint")));
    assert_eq!(choices(&before, "start_job", "name"), ["sweep"]);
    let checked = world.json(PLAIN_WF, &["checks", "HEAD"]);
    assert_eq!(checked["owner_checks"][0]["check"], "lint", "{checked}");
    let state = files_under(&world.repo.join(".wf"));

    world.writes_the_crate();
    assert_eq!(files_under(&world.repo.join(".wf")), state);
    assert_eq!(world.read("wf.toml"), FILE);
    assert_eq!(world.tools_of(THE_CRATE), before);
    assert_eq!(world.json(THE_CRATE, &["checks", "HEAD"]), checked);

    world.put("wf.toml", &format!("{FILE}{ONE_MORE_CHECK}"));
    let after_an_edit = world.tools_of(THE_CRATE);
    let checks = choices(&after_an_edit, "run_check", "check");
    assert!(checks.contains(&String::from("types")), "{checks:?}");
    let ran = world.run(THE_CRATE, &["run-check", "types"]);
    assert!(ran.status.success(), "{}", said(&ran));
}

#[test]
fn the_crate_keeps_the_guides_of_plain_wf_until_the_file_switches_them_off() {
    let world = World::with_guides();
    std::fs::create_dir(world.repo.join("guides")).unwrap();
    world.put(
        "guides/lamps.md",
        "+++\ncue = \"About the lamps\"\npaths = [\"lamps/**\"]\n+++\nMind the lamps.\n",
    );
    world.a_person_accepts_the_file();
    let list = |program| world.run(program, &["guides", "list"]);
    let before = list(PLAIN_WF);
    assert!(before.status.success(), "{}", said(&before));
    assert!(
        said(&before).contains("About the lamps"),
        "{}",
        said(&before)
    );

    world.writes_the_crate();
    let after = list(THE_CRATE);
    assert!(
        after.status.success(),
        "keep guides enabled in the crate: {}",
        said(&after)
    );
    assert_eq!(after.stdout, before.stdout);

    for off in ["format = 1\nguides = false\n", "format = 1\n"] {
        world.put("wf.toml", off);
        assert_eq!(list(THE_CRATE).status.code(), Some(2), "honour {off:?}");
    }
}

#[test]
fn write_crate_explains_which_file_controls_guards_and_guides() {
    let world = World::with_guides();
    for argument in ["--help", "sample"] {
        let ran = world.run(PLAIN_WF, &["write-crate", argument]);
        assert!(ran.status.success(), "{}", said(&ran));
        let told = said(&ran);
        for words in [
            "wf.toml",
            "checks, jobs, tools and guards",
            "guides = true above the tables",
            "Factory::command",
        ] {
            assert!(
                told.contains(words),
                "mention {words} in write-crate {argument}: {told}"
            );
        }
    }
}

#[test]
fn through_the_shim_a_job_runs_in_the_submodule_and_a_check_at_the_factorys_top() {
    let world = World::holding(&[(
        "wf.toml",
        "format = 1\n[check.here]\ncommand = 'test -f marker'\ntime = '1m'\n",
    )]);
    world.put("marker", "");
    let source = World::holding(&[]);
    world.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        source.repo.to_str().unwrap(),
        "module",
    ]);
    let module = world.repo.join("module");
    std::fs::create_dir_all(world.repo.join("examples/file-factory")).unwrap();
    let manifest = "examples/file-factory/Cargo.toml";
    world.put(manifest, "");
    let factory = wf::Install::new("file-factory", manifest, "file-factory").unwrap();
    let shim = factory.install_shim(world.dir.path(), None).unwrap();
    let copy = world.repo.join(".wf/run/0a");
    std::fs::create_dir_all(&copy).unwrap();
    std::os::unix::fs::symlink(THE_CRATE, copy.join("file-factory")).unwrap();
    let run = |args: &[&str]| {
        let ran = world
            .command(shim.path.to_str().unwrap(), &["--running"])
            .args(args)
            .current_dir(&module)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {}", said(&ran));
    };
    run(&["job", "run", "--", "touch", "ran"]);
    assert!(
        module.join("ran").is_file(),
        "keep the caller's directory for jobs"
    );
    run(&["run-check", "here"]);
    assert!(!module.join(".wf").exists());
}

#[test]
fn the_crate_is_the_compiled_example_under_its_own_name_and_pins_the_commit_of_this_wf() {
    let world = World::with_guides();
    let told = world.writes_the_crate();
    let example = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(example.join("src/main.rs")).unwrap();
    let expected = source
        .replace("\"file-factory\"", "\"sample\"")
        .replace("examples/file-factory/Cargo.toml", "harness/Cargo.toml");
    assert_eq!(world.read("harness/src/main.rs"), expected);
    let manifest: toml::Table = world.read("harness/Cargo.toml").parse().unwrap();
    let its_example: toml::Table = std::fs::read_to_string(example.join("Cargo.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let names = |manifest: &toml::Table| -> Vec<String> {
        let dependencies = manifest["dependencies"].as_table().unwrap();
        dependencies.keys().cloned().collect()
    };
    assert_eq!(names(&manifest), names(&its_example));
    let version = said(&world.run(PLAIN_WF, &["--version"]));
    let pin = &manifest["dependencies"]["wf"];
    assert_eq!(&manifest["dependencies"]["guides"], pin);
    let rev = pin["rev"].as_str().unwrap();
    assert!(version.contains(rev), "{rev}: {version}");
    assert_eq!(told["wf_revision"], rev);
    assert_eq!(told["wf_repository"], REPOSITORY);
    assert_eq!(pin["git"].as_str(), Some(REPOSITORY));
    assert!(manifest.contains_key("workspace"));
    assert!(!world.repo.join(".wf").exists());
}

#[test]
fn write_crate_says_what_it_pins_how_to_check_it_and_how_to_mend_it_before_a_commit() {
    let told = World::ready().writes_the_crate();
    let shown = said(&World::ready().run(PLAIN_WF, &["write-crate", "sample"]));
    for field in [
        "wf_repository",
        "wf_revision",
        "check_before_commit",
        "if_the_commit_is_missing",
    ] {
        let value = told[field].as_str().unwrap();
        assert!(shown.contains(value), "show {field}, {value:?}: {shown}");
    }
    assert!(
        shown.contains("commit them once the check below passes"),
        "{shown}"
    );
    let help = said(&World::ready().run(PLAIN_WF, &["write-crate", "--help"]));
    assert!(help.contains("Run that check before you commit"), "{help}");
}

#[test]
fn how_to_write_the_file_is_told_the_same_before_and_after_there_is_one_and_leaves_nothing() {
    let would_run = "format = 1\nguides = true\n\n[check.lint]\ncommand = \"touch ran\"\ntime = \"1m\"\nready = { command = \"touch ran\", remedy = \"touch ran\" }\n\n[tool.say]\ndescription = \"Say it\"\ncommand = \"touch ran\"\ntime = \"1s\"\n";
    let empty = World::holding(&[]);
    let private = World::holding(&[]);
    std::fs::create_dir_all(private.repo.join(".wf/private")).unwrap();
    private.put(".wf/private/wf.toml", would_run);
    let awaiting_trust = World::holding(&[("wf.toml", would_run)]);
    let of_a_crate = World::holding(&[("wf.toml", would_run)]);
    let mut told = Vec::new();
    for (state, world, program, is_a_harness) in [
        ("empty", &empty, PLAIN_WF, false),
        ("private file", &private, PLAIN_WF, true),
        ("awaiting trust", &awaiting_trust, PLAIN_WF, true),
        ("Rust factory", &of_a_crate, THE_CRATE, true),
    ] {
        let before = files_under(world.dir.path());
        let ran = |args: &[&str]| {
            let ran = world.run(program, args);
            assert!(ran.status.success(), "{state}, {args:?}: {}", said(&ran));
            String::from_utf8(ran.stdout).unwrap()
        };
        let first = ran(&["--help"]);
        assert_eq!(
            first.contains("run-check "),
            is_a_harness,
            "{state}: {first}"
        );
        assert!(
            first.contains("  wf-toml  ") && first.contains("how to write each entry"),
            "{state}: name wf-toml in the first help: {first}"
        );
        let help = ran(&["wf-toml", "--help"]);
        let printed = ran(&["wf-toml"]);
        assert!(help.contains(printed.trim_end()), "{state}: {help}");
        assert_eq!(
            files_under(world.dir.path()),
            before,
            "{state}: asking for help ran a command, granted trust or left state"
        );
        told.push(printed);
    }
    assert!(
        told[0].contains("[tool.find_word.input.word]"),
        "{}",
        told[0]
    );
    assert!(told.iter().all(|it| *it == told[0]), "{told:?}");
    let promised = "It runs no command of the project, grants no trust and leaves no state.\n";
    let first = told[0].lines().next().unwrap();
    assert!(
        format!("{first}\n").ends_with(promised),
        "promise what this test sees, and not that nothing is read: {first}"
    );
}

#[test]
fn with_no_hook_a_guide_about_a_failure_comes_with_the_answer_as_the_help_of_wf_toml_says() {
    let about_the_check = "failed = { check = \"lint\" }";
    let guide = |calls_for_it: &str, body: &str| {
        format!("+++\ncue = \"When it applies.\"\n{calls_for_it}\n+++\n{body}\n")
    };
    let world = World::holding(&[(
        "wf.toml",
        "format = 1\nguides = true\n\n[check.lint]\ncommand = \"exit 1\"\ntime = \"1m\"\n\n[job.build]\ncommand = \"exit 1\"\ntime = \"1m\"\n",
    )]);
    std::fs::create_dir(world.repo.join("guides")).unwrap();
    world.put("guides/lint.md", &guide(about_the_check, "Dust it."));
    let about_the_job = "failed = { check = \"build\" }";
    world.put("guides/build.md", &guide(about_the_job, "Prop it up."));
    let about_a_file = "paths = [\"wf.toml\"]";
    world.put("guides/file.md", &guide(about_a_file, "Keep it short."));
    world.a_person_accepts_the_file();

    let printed = world.run(PLAIN_WF, &["wf-toml"]);
    let help = String::from_utf8(printed.stdout).unwrap();
    let paragraph_with = |words: &str| {
        let found = help.lines().find(|line| line.contains(words));
        found.unwrap_or_else(|| panic!("say {words:?} in the help of wf-toml: {help}"))
    };
    assert!(paragraph_with("need no hook").contains(about_the_check));
    let through_hooks = paragraph_with("- Hooks of the agent app.");
    assert!(
        through_hooks.contains("guides given that wait for an edit")
            && !through_hooks.contains("failure"),
        "name only the guides that need a hook: {through_hooks}"
    );

    let services = StandIn::install(world.dir.path().join("services")).unwrap();
    let programs = std::env::var_os("PATH").unwrap();
    let first = std::iter::once(services.dir().to_path_buf());
    let path = std::env::join_paths(first.chain(std::env::split_paths(&programs))).unwrap();
    for program in [PLAIN_WF, THE_CRATE] {
        let mut server = world.command(program, &["mcp"]);
        server
            .env("PATH", &path)
            .env(RUNTIME_DIR_ENV, services.runtime_dir());
        let mut session = world.session(server);
        let checked = session.call("run_check", &json!({"check": "lint"}));
        assert!(checked.contains("Dust it."), "{program}: {checked}");
        session.call("start_job", &json!({"name": "build"}));
        let ended = session.call("job", &json!({"name": "build"}));
        assert!(ended.contains("Prop it up."), "{program}: {ended}");
        assert!(!format!("{checked}{ended}").contains("Keep it short."));
    }
}

#[test]
fn the_example_that_wf_toml_prints_serves_an_entry_of_each_kind_and_its_tool_finds_the_word() {
    let world = World::holding(&[]);
    let printed = world.json(PLAIN_WF, &["wf-toml"]);
    world.put("wf.toml", printed["example"].as_str().unwrap());
    for folder in ["docs", "web", "guides"] {
        std::fs::create_dir(world.repo.join(folder)).unwrap();
    }
    world.put("docs/room.md", "a lamp\na chair\n");
    world.put("web/page.ts", "");
    world.git(&["add", "."]);
    world.a_person_accepts_the_file();
    world.json(PLAIN_WF, &["tracker", "add", "Hang the lamp"]);
    let status = world.json(PLAIN_WF, &["status"]);
    let wrong = status["wrong_in_wf_toml"].as_array();
    assert!(wrong.is_none_or(Vec::is_empty), "{wrong:?}");
    for program in [PLAIN_WF, THE_CRATE] {
        let tried = world.run(program, &["try-tools", "--require-examples"]);
        assert!(tried.status.success(), "{program}: {}", said(&tried));
        let mut session = world.session(world.command(program, &["mcp"]));
        let tools = session.tools();
        assert_eq!(choices(&tools, "run_check", "check"), ["lint", "needed"]);
        assert_eq!(choices(&tools, "start_job", "name"), ["build"]);
        let mut finds = |word: &str| session.call("find_word", &json!({ "word": word }));
        assert_eq!(finds("chair"), "docs/room.md:2:a chair\n");
        assert!(!finds("moth").contains("room.md"));
        let guards = world.json(program, &["guards", "list"]);
        let mut guards = guards["guards"].as_array().unwrap().iter();
        assert!(guards.any(|guard| guard["guard"] == "no-pkill-by-pattern"));
        let guides = world.run(program, &["guides", "list"]);
        assert!(guides.status.success(), "{program}: {}", said(&guides));
    }
}

#[test]
fn the_check_fails_for_a_pin_only_this_machine_has_and_passes_once_others_can_fetch_it() {
    let library = |name| format!("[package]\nname = \"{name}\"\nedition = \"2024\"\n");
    let development = World::holding(&[]);
    for name in ["wf", "guides"] {
        std::fs::create_dir_all(development.repo.join(name).join("src")).unwrap();
        development.put(&format!("{name}/Cargo.toml"), &library(name));
        development.put(&format!("{name}/src/lib.rs"), "");
    }
    development.git(&["add", "."]);
    development.git(&["commit", "-qm", "offered"]);
    let offered = development.head();
    let remote = development.dir.path().join("remote.git");
    let remote_address = remote.to_str().unwrap();
    development.git(&["clone", "-q", "--bare", ".", remote_address]);
    development.git(&["commit", "-q", "--allow-empty", "-m", "local"]);
    let local = development.head();

    let world = World::ready();
    let told = world.writes_the_crate();
    let pinned = told["wf_revision"].as_str().unwrap();
    let manifest = world.read("harness/Cargo.toml");
    let changed = format!("{}\n", world.read("harness/src/main.rs"));
    world.put("harness/src/main.rs", &changed);
    let missing = |revision: &str| {
        let ran = world.checks_the_pin(&told, &remote);
        assert!(!ran.status.success(), "{}", said(&ran));
        assert!(said(&ran).contains(revision), "{}", said(&ran));
        assert!(!world.repo.join("harness/Cargo.lock").exists());
    };
    let resolves = |revision: &str| {
        let ran = world.checks_the_pin(&told, &remote);
        assert!(ran.status.success(), "{}", said(&ran));
        let lock = world.read("harness/Cargo.lock");
        assert_eq!(lock.matches(&format!("#{revision}\"")).count(), 2, "{lock}");
        std::fs::remove_file(world.repo.join("harness/Cargo.lock")).unwrap();
    };

    missing(pinned);
    world.put("harness/Cargo.toml", &manifest.replace(pinned, &offered));
    resolves(&offered);

    world.put("harness/Cargo.toml", &manifest.replace(pinned, &local));
    missing(&local);
    development.git(&["push", "-q", remote_address, "main"]);
    resolves(&local);
    assert_eq!(world.read("harness/src/main.rs"), changed);
}

#[test]
fn the_wf_server_of_mcp_json_starts_the_crate_and_the_other_servers_stay() {
    for wf in [
        json!({"command": "sh", "args": ["wf.sh", "mcp"]}),
        json!({"command": "wf", "args": ["mcp"]}),
        json!({"type": "stdio", "command": "/opt/bin/wf", "args": ["mcp"], "env": {}}),
    ] {
        let file = json!({"mcpServers": {"zed": {"command": "z"}, "wf": wf}}).to_string();
        let world = World::holding(&[("wf.toml", FILE), (".mcp.json", &file)]);
        world.writes_the_crate();
        let after: Value = serde_json::from_str(&world.read(".mcp.json")).unwrap();
        assert_eq!(after["mcpServers"]["zed"], json!({"command": "z"}));
        let line = after["mcpServers"]["wf"]["args"][1].as_str().unwrap();
        assert!(line.contains("exec sh \"$top/harness/mcp.sh\""), "{after}");
        assert!(world.repo.join("harness/mcp.sh").is_file());
    }
    let without = World::holding(&[("wf.toml", FILE)]);
    without.writes_the_crate();
    assert!(without.read(".mcp.json").contains("harness/mcp.sh"));
}

#[test]
fn a_harness_or_a_change_that_is_not_committed_is_left_and_nothing_is_written() {
    let world = World::ready();
    std::fs::create_dir(world.repo.join("harness")).unwrap();
    let told = world.refuses_and_writes_nothing("sample");
    assert!(told.contains("is already there"), "{told}");
    std::fs::remove_dir(world.repo.join("harness")).unwrap();

    world.put(".mcp.json", &format!("{STARTS_PLAIN_WF}\n"));
    let told = world.refuses_and_writes_nothing("sample");
    assert!(told.contains("changes that are not committed"), "{told}");
    world.git(&["add", ".mcp.json"]);
    let told = world.refuses_and_writes_nothing("sample");
    assert!(told.contains("changes that are not committed"), "{told}");
    world.git(&["commit", "-qm", "second"]);
    world.writes_the_crate();

    let never_committed = World::holding(&[("wf.toml", FILE)]);
    never_committed.put(".mcp.json", STARTS_PLAIN_WF);
    let told = never_committed.refuses_and_writes_nothing("sample");
    assert!(told.contains("was never committed"), "{told}");
    never_committed.put(".git/info/exclude", ".mcp.json\n");
    let told = never_committed.refuses_and_writes_nothing("sample");
    assert!(told.contains("was never committed"), "{told}");
    assert!(told.contains("git add --force"), "{told}");

    let ignored = World::holding(&[("wf.toml", FILE), (".gitignore", ".wf/\n.mcp.json\n")]);
    ignored.put(".mcp.json", STARTS_PLAIN_WF);
    let told = ignored.refuses_and_writes_nothing("sample");
    assert!(told.contains("was never committed"), "{told}");
}

#[test]
fn a_change_git_is_told_to_overlook_is_left_and_nothing_is_written() {
    for mark in ["skip-worktree", "assume-unchanged"] {
        let world = World::ready();
        let (set, clear) = (format!("--{mark}"), format!("--no-{mark}"));
        world.git(&["update-index", &set, ".mcp.json"]);
        world.put(
            ".mcp.json",
            r#"{"mcpServers": {"wf": {"command": "/opt/bin/wf", "args": ["mcp"]}}}"#,
        );
        let told = world.refuses_and_writes_nothing("sample");
        assert!(told.contains(&clear), "{told}");
        world.git(&["update-index", &clear, ".mcp.json"]);
        let told = world.refuses_and_writes_nothing("sample");
        assert!(told.contains("changes that are not committed"), "{told}");
        world.git(&["commit", "-qam", "second"]);
        world.writes_the_crate();
    }
}

#[test]
fn a_linked_mcp_json_is_judged_by_the_file_it_leads_to() {
    let world = World::holding(&[("wf.toml", FILE), ("shared.json", STARTS_PLAIN_WF)]);
    let link = world.repo.join(".mcp.json");
    std::os::unix::fs::symlink("shared.json", &link).unwrap();
    world.git(&["add", "."]);
    world.git(&["commit", "-qm", "linked"]);
    world.put("shared.json", &format!("{STARTS_PLAIN_WF}\n"));
    let told = world.refuses_and_writes_nothing("sample");
    assert!(told.contains("changes that are not committed"), "{told}");

    let outside = world.dir.path().join("outside.json");
    std::fs::write(&outside, STARTS_PLAIN_WF).unwrap();
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let told = world.refuses_and_writes_nothing("sample");
    assert!(told.contains("outside this checkout"), "{told}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), STARTS_PLAIN_WF);
}

#[test]
fn what_would_not_become_a_working_crate_is_refused_and_nothing_is_written() {
    let another_server = r#"{"mcpServers": {"wf": {"command": "workflows"}}}"#;
    let with_a_variable =
        r#"{"mcpServers": {"wf": {"command": "wf", "args": ["mcp"], "env": {"A": "b"}}}}"#;
    for (files, name, why) in [
        (&[("README", "")][..], "sample", "that file cannot be read"),
        (
            &[("wf.toml", "format = 1\n[check.lint]\ntime = \"1m\"\n")],
            "sample",
            "wf.toml:2: check.lint.command: ",
        ),
        (&[("wf.toml", FILE)], "wf", "another name"),
        (&[("wf.toml", FILE)], "my/factory", "the factory's name"),
        (
            &[("wf.toml", FILE), (".mcp.json", another_server)],
            "sample",
            "then run `wf write-crate sample` again",
        ),
        (
            &[("wf.toml", FILE), (".mcp.json", with_a_variable)],
            "sample",
            "then run `wf write-crate sample` again",
        ),
        (
            &[("wf.toml", FILE), (".mcp.json", "{")],
            "sample",
            "is not JSON",
        ),
    ] {
        let told = World::holding(files).refuses_and_writes_nothing(name);
        assert!(told.contains(why), "{why}: {told}");
    }
    let world = World::ready();
    let told = said(&world.run(THE_CRATE, &["write-crate", "sample"]));
    assert!(told.contains("in a Rust crate already"), "{told}");
    assert!(
        told.contains(".giving_guides_with(Some(guides::register))"),
        "{told}"
    );
    assert!(!world.repo.join("harness").exists());
}

#[test]
#[ignore = "builds wf in release for a crate outside the workspace: run cargo test -p file-factory --test write_crate -- --ignored the_written_crate"]
fn the_written_crate_builds_inside_a_rust_workspace_and_serves_a_session() {
    let package =
        "[package]\nname = \"project\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n";
    let world = World::holding(&[
        ("wf.toml", FILE),
        (".mcp.json", STARTS_PLAIN_WF),
        ("Cargo.toml", package),
    ]);
    std::fs::create_dir(world.repo.join("src")).unwrap();
    world.put("src/lib.rs", "");
    world.a_person_accepts_the_file();
    let before = world.tools_of(PLAIN_WF);
    let told = world.writes_the_crate();
    let home = world.dir.path().canonicalize().unwrap().join("home");
    std::fs::create_dir(&home).unwrap();
    let this_checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let path = std::env::join_paths(
        std::iter::once(home.join(".local/bin"))
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let as_a_person = |command: &str| {
        let mut shell = world.redirected(world.command("sh", &["-c", command]), this_checkout);
        shell
            .env("CARGO_HOME", tool_home("CARGO_HOME", ".cargo"))
            .env("RUSTUP_HOME", tool_home("RUSTUP_HOME", ".rustup"))
            .env("HOME", &home)
            .env("PATH", &path)
            .env_remove("CARGO_TARGET_DIR");
        shell
    };
    let resolved = world.checks_the_pin(&told, this_checkout);
    assert!(resolved.status.success(), "{}", said(&resolved));
    for command in told["run_next"].as_array().unwrap() {
        let command = command.as_str().unwrap();
        let ran = as_a_person(command).output().unwrap();
        assert!(ran.status.success(), "{command}: {}", said(&ran));
    }
    let file: Value = serde_json::from_str(&world.read(".mcp.json")).unwrap();
    let line = file["mcpServers"]["wf"]["args"][1].as_str().unwrap();
    let mut session = world.session(as_a_person(line));
    assert_eq!(session.tools(), before);
    let passed = session.call("run_check", &json!({"check": "lint"}));
    assert!(passed.contains("passed"), "{passed}");
}
