#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::{StandIn, command_in_world};

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const SUPERVISOR: &str = "job_runner = \"supervisor\"\n";
const SYSTEMDS_PROGRAMS: [&str; 2] = ["systemctl", "systemd-run"];

struct Machine {
    dir: tempfile::TempDir,
    programs: PathBuf,
    only_its_programs: bool,
}

fn git(dir: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    output.stdout
}

fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn said(output: &Output) -> String {
    let words = [&output.stdout[..], &output.stderr[..]].concat();
    String::from_utf8(words).unwrap()
}

const NO_BUS: &str = "Failed to connect to bus: No such file or directory";

impl Machine {
    fn with_no_manager_started() -> Machine {
        let machine = Machine::new();
        std::fs::create_dir(machine.at(os::RUNTIME_IN_ITS_FOLDER)).unwrap();
        machine
    }

    fn systemctl_runs(&self, script: &str) {
        let text = format!("#!/bin/sh\n{script}\n");
        os::write_program(self.programs.join("systemctl"), text).unwrap();
    }

    fn has_only_programs_that_are_not_systemds(&mut self) {
        let path = std::env::var_os("PATH").unwrap();
        for dir in std::env::split_paths(&path) {
            for program in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = program.file_name();
                if !SYSTEMDS_PROGRAMS.iter().any(|systemds| name == *systemds) {
                    let _ = std::os::unix::fs::symlink(program.path(), self.programs.join(name));
                }
            }
        }
        self.only_its_programs = true;
    }

    fn status_names(&self, runner: &str, why: &str) -> String {
        let status = json_of(&self.told(&["--json", "status"]));
        assert_eq!(status["job_runner"]["runner"], runner, "{status}");
        assert_eq!(status["job_runner"]["why"], why, "{status}");
        said(&self.told(&["status"]))
    }

    fn new() -> Machine {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for made in ["origin.git", "repo", "config/wf"] {
            std::fs::create_dir_all(at(made)).unwrap();
        }
        git(&at("origin.git"), &["init", "-q", "--bare", "-b", "main"]);
        let root = at("repo");
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["config", "user.name", "test"]);
        git(&root, &["config", "user.email", "test@localhost"]);
        std::fs::write(root.join(".gitignore"), ".wf/\n").unwrap();
        std::fs::write(root.join("notes.txt"), "one two\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "notes"]);
        let origin = at("origin.git");
        git(
            &root,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&root, &["push", "-q", "-u", "origin", "main"]);
        let programs = at("bin");
        std::fs::create_dir(&programs).unwrap();
        Machine {
            dir,
            programs,
            only_its_programs: false,
        }
    }

    fn whose_systemd_fails() -> Machine {
        let machine = Machine::new();
        for program in SYSTEMDS_PROGRAMS {
            os::write_program(
                machine.programs.join(program),
                format!(
                    "#!/bin/sh\necho \"{program} $*\" >> '{}'\nexit 1\n",
                    machine.at("systemd-calls").display()
                ),
            )
            .unwrap();
        }
        machine
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn machine_file_says(&self, text: &str) {
        std::fs::write(self.at("config/wf/machine.toml"), text).unwrap();
    }

    fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let programs = self.programs.display();
        let path = match self.only_its_programs {
            true => programs.to_string(),
            false => format!("{programs}:{}", std::env::var("PATH").unwrap()),
        };
        let mut command = command_in_world(FACTORY, self.dir.path());
        command
            .args(args)
            .current_dir(dir)
            .env("XDG_CONFIG_HOME", self.at("config"))
            .env("PATH", path)
            .env("CLAUDE_CONFIG_DIR", self.at("no-claude"))
            .env("CLAUDE_CODE_SESSION_ID", "a-session")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env_remove("T3CODE_THREAD_ID")
            .env_remove("T3CODE_HOME");
        command
    }

    fn told(&self, args: &[&str]) -> Output {
        self.command(&self.at("repo"), args).output().unwrap()
    }

    fn starts(&self, command: &[&str]) -> String {
        let mut args = vec!["--json", "job", "start", "--memory-needed", "1M", "--"];
        args.extend_from_slice(command);
        let started = self.told(&args);
        assert!(started.status.success(), "{started:?}");
        json_of(&started)["id"].to_string()
    }

    fn systemd_calls(&self) -> String {
        std::fs::read_to_string(self.at("systemd-calls")).unwrap_or_default()
    }

    fn session(&self) -> Session {
        Session::begun_by(self.command(&self.at("repo"), &["mcp"]))
    }

    fn session_whose_gate_runs(&self, gate: &Path) -> Session {
        let mut server = self.command(&self.at("repo"), &["mcp"]);
        server.env("TOOL_FACTORY_WRAPPED_TOOL", gate);
        Session::begun_by(server)
    }

    fn jobs(&self) -> Vec<Value> {
        let listed = json_of(&self.told(&["--json", "job", "list"]));
        listed.as_array().unwrap().clone()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let listed = self.told(&["--json", "job", "list"]);
        let jobs: Value = serde_json::from_slice(&listed.stdout).unwrap_or_default();
        for job in jobs.as_array().into_iter().flatten() {
            if job["ended_at"].is_null() {
                let id = job["id"].to_string();
                self.told(&["job", "stop", &id]);
                self.told(&["job", "wait", &id, "--timeout", "15s"]);
            }
        }
    }
}

struct Session {
    server: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    asked: i64,
}

impl Session {
    fn begun_by(mut command: Command) -> Session {
        let mut server = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut session = Session {
            stdin: server.stdin.take().unwrap(),
            stdout: BufReader::new(server.stdout.take().unwrap()),
            server,
            asked: 0,
        };
        session.asks(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        session.sends(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        session
    }

    fn sends(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    fn asks(&mut self, method: &str, params: Value) -> Value {
        self.asked += 1;
        let id = self.asked;
        self.sends(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"));
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    fn calls(&mut self, tool: &str, arguments: Value) -> (bool, String) {
        let reply = self.asks("tools/call", json!({"name": tool, "arguments": arguments}));
        let result = &reply["result"];
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (result["isError"].as_bool().unwrap(), text)
    }

    fn answered(&mut self, tool: &str, arguments: Value) -> String {
        let (refused, text) = self.calls(tool, arguments);
        assert!(!refused, "{tool}: {text}");
        text
    }

    fn hears_how_its_job_ends(&mut self, name: &str) -> String {
        let started = self.answered("start_job", json!({"name": name}));
        let (_, rest) = started.split_once("as job ").unwrap();
        let id: i64 = rest.split_once('.').unwrap().0.parse().unwrap();
        self.answered("job", json!({"id": id, "wait_seconds": 60}))
    }
}

fn tree_named_in(asked: &str) -> &str {
    asked
        .split_whitespace()
        .map(|word| word.trim_matches(['`', '.', ',', ':', ';']))
        .find(|word| word.contains("/.wf/work/"))
        .unwrap_or_else(|| panic!("{asked}"))
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[test]
fn a_session_checks_starts_jobs_and_works_a_unit_where_systemd_fails_and_the_file_says_supervisor()
{
    let machine = Machine::whose_systemd_fails();
    machine.machine_file_says(SUPERVISOR);
    let mut session = machine.session();
    let has_notes = json!({"check": "has_notes", "wait_seconds": 60});
    let passed = session.answered("run_check", has_notes.clone());
    assert!(passed.contains("passed"), "{passed}");
    std::fs::write(machine.at("repo/notes.txt"), "none\n").unwrap();
    let failed = session.answered("run_check", has_notes);
    assert!(failed.contains("failed"), "{failed}");
    git(&machine.at("repo"), &["checkout", "-q", "notes.txt"]);
    let ended = session.hears_how_its_job_ends("count_notes");
    assert!(ended.contains("succeeded (exit 0)"), "{ended}");

    let added = machine.told(&["--json", "tracker", "add", "--kind", "notes", "Write done"]);
    let unit = json_of(&added)["id"].to_string();
    let asked = session.answered("take", json!({"unit": unit, "wait_seconds": 60}));
    assert!(!asked.contains("cannot land here"), "{asked}");
    let tree = tree_named_in(&asked);
    let ended = session.hears_how_its_job_ends("count_note_lines");
    assert!(ended.contains("succeeded (exit 0)"), "{ended}");
    std::fs::write(Path::new(tree).join("notes.txt"), "done\n").unwrap();
    git(Path::new(tree), &["commit", "-qam", "notes"]);
    let says_done = json!({"check": "says_done", "wait_seconds": 60});
    let passed = session.answered("run_check", says_done);
    assert!(passed.contains("passed"), "{passed}");
    let done = json!({"outcome": "done", "report": "wrote it", "wait_seconds": 120});
    let landed = session.answered("submit", done);
    let shown = json_of(&machine.told(&["--json", "tracker", "show", &unit]));
    assert_eq!(shown["unit"]["state"], "done", "{landed}");

    let jobs = json_of(&machine.told(&["--json", "job", "list"]));
    let jobs = jobs.as_array().unwrap();
    assert_eq!(jobs.len(), 5, "{jobs:?}");
    for job in jobs {
        assert_eq!(job["spec"]["runner"], "supervisor", "{job}");
    }
    assert_eq!(machine.systemd_calls(), "");
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "starts a job under systemd")]
fn a_job_asks_systemd_where_the_file_names_no_runner() {
    let machine = Machine::whose_systemd_fails();
    let refused = machine.told(&["job", "start", "--", "true"]);
    assert!(!refused.status.success(), "{refused:?}");
    assert_ne!(machine.systemd_calls(), "");
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "reads the Linux process table")]
fn job_wait_sees_a_supervised_job_running_without_ps_and_reports_its_exit_code() {
    let machine = Machine::new();
    machine.machine_file_says(SUPERVISOR);
    os::write_program(machine.programs.join("ps"), "#!/bin/sh\nexit 126\n").unwrap();
    let waits = test_services::wait_in_sh!(until "[ -f release ]", "the test to release the job");
    let id = machine.starts(&["sh", "-c", &format!("{waits}; exit 3")]);
    let wait = |timeout| machine.told(&["--json", "job", "wait", &id, "--timeout", timeout]);
    let running = wait("1s");
    let room = machine.told(&["--json", "job", "room"]);
    std::fs::write(machine.at("repo/release"), "").unwrap();
    let ended = wait("20s");

    assert!(!said(&running).contains("job.unknown"), "{running:?}");
    assert_eq!(json_of(&running)["job"]["state"], "running", "{running:?}");
    assert_eq!(
        json_of(&room)["promised"][0]["ours"].to_string(),
        id,
        "{room:?}"
    );
    assert_eq!(json_of(&ended)["job"]["ending"]["code"], 3, "{ended:?}");
}

#[test]
fn the_shell_starts_waits_for_stops_and_counts_jobs_where_systemd_fails() {
    let machine = Machine::whose_systemd_fails();
    machine.machine_file_says(SUPERVISOR);
    let ends = machine.starts(&["sh", "-c", "exit 3"]);
    let waited = machine.told(&["--json", "job", "wait", &ends, "--timeout", "60s"]);
    assert_eq!(waited.status.code(), Some(1), "{waited:?}");
    assert_eq!(json_of(&waited)["job"]["ending"]["code"], 3);

    let sleeps = machine.starts(&["sleep", "60"]);
    let room = json_of(&machine.told(&["--json", "job", "room"]));
    assert_eq!(room["promised"][0]["ours"].to_string(), sleeps, "{room}");
    let stopped = machine.told(&["job", "stop", &sleeps]);
    assert!(stopped.status.success(), "{stopped:?}");
    let waited = machine.told(&["--json", "job", "wait", &sleeps, "--timeout", "60s"]);
    assert_eq!(json_of(&waited)["job"]["ending"]["how"], "stopped");

    let help = said(&machine.told(&["job", "--help"]));
    assert!(help.contains("detached under the job supervisor"), "{help}");
}

#[test]
fn under_the_supervisor_run_commands_refuse_before_opening_the_store_or_changing_refs() {
    let machine = Machine::whose_systemd_fails();
    machine.machine_file_says(SUPERVISOR);
    let repo = machine.at("repo");
    let state = repo.join(".wf");
    let snapshot = || {
        (
            std::fs::read(state.join("state.db")).ok(),
            std::fs::read(state.join("state.db-wal")).ok(),
            git(&repo, &["show-ref"]),
            git(&machine.at("origin.git"), &["show-ref"]),
        )
    };
    let all_refuse = || {
        let before = snapshot();
        let mut up = None;
        for args in [
            &["up"][..],
            &["up", "--dry-run"],
            &["up", "--back"],
            &["down"],
            &["lane", "--name", "a", "--once"],
            &["lane", "--name", "a", "--once", "--run", "1"],
            &["lander", "--once"],
            &["stack-lander", "--once"],
            &["stack-lander", "--once", "--run", "1"],
        ] {
            let refused = machine.told(args);
            assert!(!refused.status.success(), "{args:?}: {refused:?}");
            let message = said(&refused);
            for part in [
                "lanes and landers need Linux with systemd",
                "Everything a session you start yourself uses works here",
                "the job supervisor",
            ] {
                assert!(message.contains(part), "{args:?}: {message}");
            }
            if args[0] == "up" {
                assert_eq!(up.get_or_insert_with(|| message.clone()), &message);
            }
            assert!(
                before == snapshot(),
                "{args:?} changed the store or git refs"
            );
            assert_eq!(machine.systemd_calls(), "", "{args:?}");
        }
    };
    all_refuse();
    assert!(
        !state.exists(),
        "refuse before creating the state directory"
    );
    let added = machine.told(&["--json", "tracker", "add", "--kind", "notes", "Write done"]);
    let unit = json_of(&added)["id"].to_string();
    all_refuse();
    let shown = json_of(&machine.told(&["--json", "tracker", "show", &unit]));
    assert_eq!(shown["unit"]["state"], "queued", "{shown}");
    assert_eq!(shown["unit"]["attempt"], 0, "{shown}");
    machine.status_names("supervisor", "machine_file");
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "starts a job under systemd")]
fn a_job_left_under_systemd_when_the_file_changed_is_named_as_that_and_never_called_lost() {
    let machine = Machine::new();
    let systemd = StandIn::install(&machine.programs).unwrap();
    let id = machine.starts(&["sleep", "60"]);
    assert_eq!(
        systemd.started().len(),
        1,
        "without the line it is systemd's"
    );
    let help = said(&machine.told(&["job", "--help"]));
    assert!(help.contains("detached under systemd"), "{help}");

    machine.machine_file_says(SUPERVISOR);
    let names_both = |told: &Output| {
        let said = said(told);
        for part in [
            "started under the job runner systemd",
            "this machine's is supervisor now",
            "job_runner = \"systemd\"",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
    };
    for args in [
        &["job", "observe", &id][..],
        &["job", "list"],
        &["job", "show", &id],
        &["job", "room"],
    ] {
        let told = machine.told(args);
        assert!(told.status.success(), "{told:?}");
        names_both(&told);
    }
    for args in [&["job", "stop", &id][..], &["job", "wait", &id]] {
        let refused = machine.told(args);
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        names_both(&refused);
    }
    let shown = json_of(&machine.told(&["--json", "job", "show", &id]));
    assert!(shown["job"]["ended_at"].is_null(), "{shown}");
    assert_eq!(shown["under_another_runner"]["started_under"], "systemd");

    machine.machine_file_says("job_runner = \"systemd\"\n");
    let stopped = machine.told(&["job", "stop", &id]);
    assert!(stopped.status.success(), "{stopped:?}");
    let waited = machine.told(&["--json", "job", "wait", &id, "--timeout", "60s"]);
    assert_eq!(json_of(&waited)["job"]["ending"]["how"], "stopped");
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "starts a job under systemd")]
fn an_open_session_starts_its_next_jobs_under_the_runner_the_changed_file_names() {
    let machine = Machine::new();
    let systemd = StandIn::install(&machine.programs).unwrap();
    let mut session = machine.session();
    let uses = |session: &mut Session, runner: &str| {
        let before = machine.jobs().len();
        let ended = session.hears_how_its_job_ends("count_notes");
        assert!(ended.contains("succeeded (exit 0)"), "{runner}: {ended}");
        let restarted = json!({"check": "has_notes", "wait_seconds": 60, "restart": true});
        let passed = session.answered("run_check", restarted);
        assert!(passed.contains("passed"), "{runner}: {passed}");
        let jobs = machine.jobs();
        assert_eq!(jobs.len(), before + 2, "{jobs:?}");
        jobs.iter()
            .filter(|job| job["spec"]["runner"] == runner)
            .count()
    };
    assert_eq!(uses(&mut session, "systemd"), 2);
    machine.machine_file_says(SUPERVISOR);
    assert_eq!(uses(&mut session, "supervisor"), 2);
    assert_eq!(systemd.started().len(), 2);
    machine.machine_file_says("");
    assert_eq!(uses(&mut session, "systemd"), 4);
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "starts a job under systemd")]
fn a_session_hears_which_runner_its_units_check_was_left_under_and_goes_on_once_the_line_is_back() {
    let machine = Machine::new();
    let _systemd = StandIn::install(&machine.programs).unwrap();
    let gate = machine.at("gate");
    let (began, go) = (machine.at("began"), machine.at("go"));
    let waits = test_services::wait_in_sh!(until "[ -e \"$go\" ]", "the test to let the gate end");
    os::write_program(
        &gate,
        format!(
            "#!/bin/sh\ngo='{}'\n: > '{}'\n{waits}\n",
            go.display(),
            began.display()
        ),
    )
    .unwrap();
    let added = machine.told(&["--json", "tracker", "add", "--kind", "notes", "Write done"]);
    let unit = json_of(&added)["id"].to_string();
    let mut session = machine.session_whose_gate_runs(&gate);
    let asked = session.answered("take", json!({"unit": unit, "wait_seconds": 60}));
    let tree = tree_named_in(&asked);
    std::fs::write(Path::new(tree).join("notes.txt"), "done\n").unwrap();
    git(Path::new(tree), &["commit", "-qam", "notes"]);
    let names_the_runner = |said: &str| {
        for part in [
            "cannot go on, at its step check",
            "neither lost nor failed",
            "started under the job runner systemd",
            "this machine's is supervisor now",
            "job_runner = \"systemd\"",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
    };
    let submitted = std::thread::scope(|scope| {
        scope.spawn(|| {
            test_services::until("the gate to run", || began.exists());
            machine.machine_file_says(SUPERVISOR);
        });
        let done = json!({"outcome": "done", "report": "wrote it", "wait_seconds": 120});
        session.answered("submit", done)
    });
    names_the_runner(&submitted);

    drop(session);
    let mut session = machine.session_whose_gate_runs(&gate);
    let waits = json!({"wait_seconds": 60});
    names_the_runner(&session.answered("take", waits.clone()));
    let shown = json_of(&machine.told(&["--json", "tracker", "show", &unit]));
    assert_eq!(shown["unit"]["attempt"], 1, "{shown}");
    let jobs = machine.jobs();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0]["state"], "running", "{jobs:?}");

    std::fs::write(&go, "").unwrap();
    machine.machine_file_says("job_runner = \"systemd\"\n");
    let landed = session.answered("take", waits);
    let shown = json_of(&machine.told(&["--json", "tracker", "show", &unit]));
    assert_eq!(shown["unit"]["state"], "done", "{landed}");
    assert_eq!(shown["unit"]["attempt"], 1, "{shown}");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a Mac keeps itself awake for a job"
)]
fn job_start_asked_to_keep_a_machine_awake_that_it_cannot_runs_the_job_and_says_so() {
    let machine = Machine::whose_systemd_fails();
    machine.machine_file_says(SUPERVISOR);
    for (flag, says_so) in [(&["--stay-awake"][..], true), (&[], false)] {
        let args = [&["--json", "job", "start"], flag, &["--", "true"]].concat();
        let started = machine.told(&args);
        assert!(started.status.success(), "{started:?}");
        let warned = String::from_utf8_lossy(&started.stderr);
        assert_eq!(warned.contains("only on a Mac"), says_so, "{warned}");
        let id = json_of(&started)["id"].to_string();
        let waited = machine.told(&["job", "wait", &id, "--timeout", "15s"]);
        assert!(waited.status.success(), "{waited:?}");
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "picks a job runner by the service manager, which a Mac never has"
)]
fn with_no_systemctl_and_no_machine_file_a_check_passes_and_fails_and_status_says_why() {
    let mut machine = Machine::with_no_manager_started();
    machine.has_only_programs_that_are_not_systemds();
    let mut session = machine.session();
    let has_notes = json!({"check": "has_notes", "wait_seconds": 60});
    let passed = session.answered("run_check", has_notes.clone());
    assert!(passed.contains("passed"), "{passed}");
    std::fs::write(machine.at("repo/notes.txt"), "none\n").unwrap();
    let failed = session.answered("run_check", has_notes);
    assert!(failed.contains("failed"), "{failed}");
    for job in machine.jobs() {
        assert_eq!(job["spec"]["runner"], "supervisor", "{job}");
    }
    let status = machine.status_names("supervisor", "no_user_manager");
    let line = "jobs run under supervisor, wf's own runner, as this user has no service manager here (systemctl is not on the PATH)";
    assert!(status.contains(line), "{status}");
    let lane = said(&machine.told(&["lane", "--name", "a", "--once"]));
    assert!(lane.contains("the lane claimed nothing"), "{lane}");
    assert!(lane.contains("systemctl is not on the PATH"), "{lane}");
    let up = said(&machine.told(&["up"]));
    assert!(
        up.contains("lanes and landers need Linux with systemd")
            && up.contains("systemctl is not on the PATH"),
        "{up}"
    );

    machine.machine_file_says("job_runner = \"systemd\"\n");
    let refused = machine.told(&["job", "start", "--", "true"]);
    assert!(!refused.status.success(), "{refused:?}");
    let status = machine.status_names("systemd", "machine_file");
    assert!(
        status.contains("jobs run under systemd, as job_runner in"),
        "{status}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "picks a job runner by the service manager, which a Mac never has"
)]
fn a_systemctl_that_finds_no_manager_where_none_was_started_leaves_jobs_to_the_supervisor() {
    let machine = Machine::with_no_manager_started();
    machine.systemctl_runs(&format!("echo '{NO_BUS}' >&2; exit 1"));
    let id = machine.starts(&["true"]);
    let waited = machine.told(&["--json", "job", "wait", &id, "--timeout", "60s"]);
    assert_eq!(json_of(&waited)["job"]["ending"]["code"], 0, "{waited:?}");
    let status = machine.status_names("supervisor", "no_user_manager");
    assert!(status.contains(NO_BUS), "{status}");
}

fn no_job_starts_without_the_manager(machine: &Machine, why: &str) {
    let made = machine.told(&["tracker", "add", "--kind", "notes", "Write done"]);
    assert!(made.status.success(), "{made:?}");
    let refused = machine.told(&["job", "start", "--", "true"]);
    assert!(!refused.status.success(), "{refused:?}");
    let refused = said(&refused);
    for part in ["the user service manager", "did not answer", why] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    let listed = json_of(&machine.told(&["--json", "job", "list"]));
    assert_eq!(listed, json!([]));
    let status = machine.status_names("systemd", "usual_here");
    assert!(
        status.contains("jobs run under systemd, the usual"),
        "{status}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "picks a job runner by the service manager, which a Mac never has"
)]
fn a_manager_that_is_slow_is_an_error_and_no_job_runs_without_it() {
    let machine = Machine::with_no_manager_started();
    machine.systemctl_runs("exec sleep 60");
    no_job_starts_without_the_manager(&machine, "gave no answer within");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "picks a job runner by the service manager, which a Mac never has"
)]
fn a_manager_that_refuses_is_an_error_and_no_job_runs_without_it() {
    let machine = Machine::with_no_manager_started();
    machine.systemctl_runs("echo 'Failed to connect to bus: Permission denied' >&2; exit 1");
    no_job_starts_without_the_manager(&machine, "Permission denied");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "picks a job runner by the service manager, which a Mac never has"
)]
fn a_manager_whose_socket_is_there_and_out_of_reach_is_an_error_even_with_no_systemctl() {
    let mut machine = Machine::with_no_manager_started();
    let systemd = machine.at(os::RUNTIME_IN_ITS_FOLDER).join("systemd");
    std::fs::create_dir(&systemd).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(systemd.join("private")).unwrap();
    machine.systemctl_runs(&format!("echo '{NO_BUS}' >&2; exit 1"));
    no_job_starts_without_the_manager(&machine, NO_BUS);

    std::fs::remove_file(machine.programs.join("systemctl")).unwrap();
    machine.has_only_programs_that_are_not_systemds();
    let refused = machine.told(&["job", "start", "--", "true"]);
    assert!(!refused.status.success(), "{refused:?}");
    machine.status_names("systemd", "usual_here");
}

#[test]
fn a_job_that_needs_more_than_the_container_allows_is_refused_with_the_limit_named() {
    const GIB: u64 = 1 << 30;
    let machine = Machine::with_no_manager_started();
    machine.systemctl_runs(&format!("echo '{NO_BUS}' >&2; exit 1"));
    let kib = 64 * GIB / 1024;
    let meminfo = format!("MemTotal: {kib} kB\nMemAvailable: {kib} kB\n");
    std::fs::write(machine.at(os::MEMINFO_IN_ITS_FOLDER), meminfo).unwrap();
    let needs_6 = ["job", "start", "--memory-needed", "6G", "--", "true"];
    let admitted = machine.told(&needs_6);
    assert!(admitted.status.success(), "{admitted:?}");

    let cgroup = machine.at(os::CGROUPS_IN_ITS_FOLDER);
    std::fs::create_dir(&cgroup).unwrap();
    std::fs::write(cgroup.join("memory.max"), format!("{}\n", 4 * GIB)).unwrap();
    std::fs::write(cgroup.join("memory.current"), format!("{GIB}\n")).unwrap();
    let refused = machine.told(&needs_6);
    assert!(!refused.status.success(), "{refused:?}");
    let refused = said(&refused);
    assert!(
        refused.contains("3.0 GiB available of the 4.0 GiB that the control group"),
        "{refused}"
    );
}
