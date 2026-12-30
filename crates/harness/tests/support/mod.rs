#![allow(dead_code)]

pub mod chooses_tests;
pub mod github;
pub mod runner;
pub mod synthetic_case;
pub mod trial_case;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use test_services::{MadeOnce, RUNTIME_DIR_ENV, StandIn, command_in_world, is_a_factorys_setting};

pub const COMMAND_TIME_LIMIT: Duration = Duration::from_secs(240);

pub const EDITED: &str = "greeting.txt";
pub const GATE_FINDING: &str = "the greeting is too short";

const SET_BY_A_SURROUNDING_FACTORY: &[&str] = &[
    "WF_STATE_DIR",
    "WF_UNIT",
    "WF_ATTEMPT",
    "WF_EFFECT",
    "WF_PROMPT_FILE",
    "WF_REVIEW",
    "WF_SUBMIT",
    "WF_STARTED_OUTSIDE_A_UNIT",
    lane::CLAUDE_SESSION_VAR,
    lane::T3_THREAD_VAR,
];

fn config_with_no_machine_limits(world: &Path) -> PathBuf {
    world.join("config-with-no-machine-limits")
}

fn apart_from_a_surrounding_factory(program: &str, world: &Path) -> Command {
    let mut command = command_in_world(program, world);
    for name in SET_BY_A_SURROUNDING_FACTORY {
        command.env_remove(name);
    }
    command
        .current_dir(world)
        .env("XDG_CONFIG_HOME", config_with_no_machine_limits(world));
    command
}

pub fn wfactory(world: &Path) -> Command {
    apart_from_a_surrounding_factory(env!("CARGO_BIN_EXE_wfactory"), world)
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub fn issue() -> Value {
    let none = json!({"nodes": [], "totalCount": 0});
    json!({
        "number": 42,
        "title": "Say hello",
        "body": "Greet the reader.",
        "state": "OPEN",
        "url": "https://github.test/o/r/issues/42",
        "labels": [],
        "parent": null,
        "subIssues": none,
        "blockedBy": none,
        "blocking": none,
        "comments": [],
    })
}

static SEEDED_REPOSITORIES: MadeOnce = MadeOnce::new();

fn makes_seeded_repositories(root: &Path) {
    git(root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
    git(root, &["init", "-q", "-b", "main", "repo"]);
    let origin = root.join("origin.git").display().to_string();
    let repo = root.join("repo");
    git(&repo, &["remote", "add", "origin", &origin]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "seed"]);
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
}

pub struct World {
    dir: tempfile::TempDir,
    pub stand_in: Option<StandIn>,
}

impl World {
    pub fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let stand_in = StandIn::install(dir.path().join("services")).unwrap();
        World::with(dir, Some(stand_in))
    }

    pub fn on_real_systemd() -> World {
        World::with(tempfile::tempdir().unwrap(), None)
    }

    fn with(dir: tempfile::TempDir, stand_in: Option<StandIn>) -> World {
        let world = World { dir, stand_in };
        for made in ["bin", "prompts", "state"] {
            std::fs::create_dir(world.at(made)).unwrap();
        }
        SEEDED_REPOSITORIES
            .put_in(&world.at(""), makes_seeded_repositories)
            .unwrap();
        world.installs("gh", &format!("{}\nexit 1", world.records("gh $*")));
        world.gate_needs_lines(1);
        world.workers_edit_by(&format!("echo hello >> {EDITED}"));
        world.installs("cargo", &world.gate());
        world.installs("worker", &world.worker());
        world
    }

    pub fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn leaves_its_journal_in(&self, state: &Path) {
        for kept in [wf::DATABASE_FILE, "prompts"] {
            let kept = self.at("state").join(kept);
            if kept.exists() {
                succeeds({
                    let mut copy = Command::new("cp");
                    copy.arg("-R").args([&kept, state]);
                    copy
                });
            }
        }
    }

    pub fn installs(&self, program: &str, script: &str) {
        os::write_program(
            self.at("bin").join(program),
            format!("#!/bin/sh\nset -eu\n{script}\n"),
        )
        .unwrap();
    }

    fn records(&self, call: &str) -> String {
        format!(
            r#"printf '%s\n' "$(printf '%s' "{call}" | tr '\n' ' ')" >> '{}'"#,
            self.at("calls").display()
        )
    }

    fn gate(&self) -> String {
        format!(
            r#"{records}
if [ "$(wc -l < {EDITED})" -lt "$(cat '{needs}')" ]; then
  echo '{GATE_FINDING}'
  exit 1
fi"#,
            records = self.records("cargo $*"),
            needs = self.at("gate-needs").display(),
        )
    }

    fn worker(&self) -> String {
        format!(
            r#"if grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then
  role=review
  tool=Read
  outcome=pass
  report='scripted review'
  if [ -f '{reviewing}' ]; then . '{reviewing}'; fi
  if [ -f '{findings}' ]; then
    outcome=fix
    report=$(cat '{findings}')
    rm '{findings}'
    if [ -f '{then_finds}' ]; then mv '{then_finds}' '{findings}'; fi
    if [ -f '{once_found}' ]; then . '{once_found}'; fi
  fi
else
  role=work
  tool=Edit
  outcome=done
  report='scripted work'
  . '{edit}'
fi
count=$(ls '{prompts}' | wc -l)
cp "$WF_PROMPT_FILE" "{prompts}/$((count + 1))-$role"
{records}
echo '{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"'"$tool"'","input":{{}}}}]}}}}'
says=--report
if [ "$outcome" = fix ]; then says=--finding; fi
submits() {{ eval "$WF_SUBMIT --outcome $outcome $says \"\$report\""; }}
submits || submits"#,
            edit = self.at("edit").display(),
            findings = self.at("findings").display(),
            once_found = self.at("once-found").display(),
            prompts = self.at("prompts").display(),
            records = self.records("session $role"),
            reviewing = self.at("reviewing").display(),
            then_finds = self.at("then-finds").display(),
        )
    }

    pub fn gate_needs_lines(&self, lines: usize) {
        std::fs::write(self.at("gate-needs"), lines.to_string()).unwrap();
    }

    pub fn gate_first(&self, script: &str) {
        self.installs("cargo", &format!("{script}\n{}", self.gate()));
    }

    pub fn workers_edit_by(&self, script: &str) {
        std::fs::write(self.at("edit"), format!("{script}\n")).unwrap();
    }

    pub fn reviews_first(&self, script: &str) {
        std::fs::write(self.at("reviewing"), format!("{script}\n")).unwrap();
    }

    pub fn next_review_finds(&self, findings: &str) {
        std::fs::write(self.at("findings"), format!("new: {findings}")).unwrap();
    }

    pub fn the_review_after_it_finds(&self, kind: &str, finding: &str) {
        std::fs::write(self.at("then-finds"), format!("{kind}: {finding}")).unwrap();
    }

    pub fn once_a_review_finds_something(&self, script: &str) {
        std::fs::write(self.at("once-found"), format!("{script}\n")).unwrap();
    }

    pub fn prompts(&self) -> Vec<(String, String)> {
        let mut names: Vec<String> = std::fs::read_dir(self.at("prompts"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort_by_key(|name| name.split_once('-').unwrap().0.parse::<usize>().unwrap());
        names
            .into_iter()
            .map(|name| {
                let prompt = std::fs::read_to_string(self.at("prompts").join(&name)).unwrap();
                let role = name.split_once('-').unwrap().1.to_owned();
                (role, prompt)
            })
            .collect()
    }

    pub fn calls(&self) -> Vec<String> {
        self.lines("calls")
    }

    fn lines(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.at(name))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn calls_of(&self, program: &str) -> Vec<String> {
        self.calls()
            .iter()
            .filter_map(|call| call.strip_prefix(program)?.strip_prefix(' '))
            .map(String::from)
            .collect()
    }

    pub fn gh_calls(&self) -> Vec<String> {
        self.calls_of("gh")
    }

    pub fn cargo_calls(&self) -> Vec<String> {
        self.calls_of("cargo")
    }

    pub fn runs_a_trial(&self, base: &str, assignment: &Path, world: &Path) -> cases::TrialEnded {
        let state = self.at("state");
        let mut caller_env: BTreeMap<OsString, OsString> = std::env::vars_os()
            .filter(|(name, _)| {
                !is_a_factorys_setting(name)
                    && !SET_BY_A_SURROUNDING_FACTORY.iter().any(|set| name == *set)
            })
            .collect();
        for (name, value) in [
            ("PATH", self.path()),
            ("WFACTORY_TRIAL_WORKER", self.at("bin/worker").into()),
            ("WF_USAGE_FILE", self.at("usage.json").into()),
            ("WF_STATE_DIR", state.into()),
            (
                "XDG_CONFIG_HOME",
                config_with_no_machine_limits(self.dir.path()).into(),
            ),
            ("WF_UNIT", "77".into()),
            ("WF_ATTEMPT", "9".into()),
            ("WF_EFFECT", "5".into()),
            ("GIT_DIR", self.repo().join(".git").into()),
            (os::ADMISSION_DIR_ENV, self.dir.path().into()),
        ] {
            caller_env.insert(name.into(), value);
        }
        if let Some(services) = &self.stand_in {
            caller_env.insert(RUNTIME_DIR_ENV.into(), services.runtime_dir().into());
        }
        self.installs(
            "factory",
            &format!(
                "env > '{}'\nexec timeout --kill-after=10 {} '{}' \"$@\"",
                self.at("factory-env").display(),
                COMMAND_TIME_LIMIT.as_secs(),
                env!("CARGO_BIN_EXE_wfactory")
            ),
        );
        cases::Trial {
            factory: &self.at("bin/factory"),
            repository: &self.repo(),
            base,
            assignment,
            arm: None,
            gate: None,
            world,
            recorded_answer: None,
            kept: None,
            caller_env,
        }
        .run(jiff::Timestamp::UNIX_EPOCH)
        .unwrap()
    }

    pub fn factory_env(&self) -> Vec<String> {
        self.lines("factory-env")
    }

    pub fn saw(&self) -> Vec<String> {
        self.lines("saw")
    }

    pub fn claude_records_its_calls(&self) {
        self.installs(
            "claude",
            &format!("{}\n{}", self.records("claude $*"), self.worker()),
        );
    }

    pub fn claude_calls(&self) -> Vec<String> {
        self.calls_of("claude")
    }

    pub fn worker_first(&self, script: &str) {
        self.installs(
            "worker",
            &format!(
                "saw='{}'\n{script}\n{}",
                self.at("saw").display(),
                self.worker()
            ),
        );
    }

    fn path(&self) -> OsString {
        std::env::join_paths(
            std::iter::once(self.at("bin"))
                .chain(self.stand_in.iter().map(|services| services.dir().into()))
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap()
    }

    pub fn origin_refs(&self) -> String {
        git(&self.at("origin.git"), &["for-each-ref"])
    }

    pub fn freezes_an_issue(&self) -> PathBuf {
        let path = self.at("frozen.json");
        std::fs::write(&path, issue().to_string()).unwrap();
        path
    }

    pub fn usual(&self, args: &[&str]) -> Command {
        let mut command = apart_from_a_surrounding_factory("timeout", self.dir.path());
        command
            .arg("--kill-after=10")
            .arg(COMMAND_TIME_LIMIT.as_secs().to_string())
            .arg(env!("CARGO_BIN_EXE_wfactory"))
            .args(args)
            .current_dir(self.repo())
            .env("PATH", self.path())
            .env("WF_STATE_DIR", self.at("state"))
            .env("WF_USAGE_FILE", self.at("usage.json"))
            .env("WF_GITHUB_FILE", self.at("github.json"))
            .env("WFACTORY_TRIAL_WORKER", self.at("bin").join("worker"));
        if let Some(services) = &self.stand_in {
            command.env(RUNTIME_DIR_ENV, services.runtime_dir());
        }
        command
    }

    pub fn trial(&self, args: &[&str]) -> Command {
        let mut command = self.usual(args);
        command.env("WFACTORY_TRIAL", "on");
        command
    }
}

pub fn only_the_work_session_lacks(claude_calls: &[String], tool: &str) {
    let hides = format!(" --disallowedTools mcp__wf__{tool} --");
    let [work, review] = claude_calls else {
        panic!("not one work session and one review: {claude_calls:#?}");
    };
    assert!(work.contains(&hides), "{work}");
    assert!(!review.contains("--disallowedTools"), "{review}");
}

pub fn succeeds(mut command: Command) -> Output {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {output:?}");
    output
}

pub fn answers(command: Command) -> Value {
    serde_json::from_slice(&succeeds(command).stdout).unwrap()
}

pub fn make_an_empty_state(state: &Path) {
    std::fs::create_dir_all(state).unwrap();
    drop(store::Store::open(&state.join(wf::DATABASE_FILE), uuid::Uuid::now_v7()).unwrap());
}

pub fn has_a_running_lane(state: &Path, launched_at: jiff::Timestamp) {
    let mut store =
        store::Store::open(&state.join(wf::DATABASE_FILE), uuid::Uuid::from_u128(1)).unwrap();
    let up = tracker::Up {
        lanes: Some(1),
        ..tracker::Up::default()
    };
    let run = tracker::Runs::new(&mut store)
        .up(&up, launched_at)
        .unwrap()
        .run;
    let lane = jobs::Request {
        merge_check: false,
        command: vec!["toy".into(), "lane".into()],
        dir: state.to_path_buf(),
        env: std::collections::BTreeMap::new(),
        output_dir: state.join("jobs"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(10),
        time_limit: None,
        tag: Some(
            lane::MemberTag {
                run: run.id,
                seat: 1,
                start: 1,
            }
            .to_string(),
        ),
        sandbox: None,
    };
    jobs::Jobs::new(&mut store, &test_services::Scripted::new())
        .launch(&lane, "keeper", launched_at)
        .unwrap();
}

pub fn session_began(state: &Path, effect: i64, unit: i64, ask: &Value) {
    rusqlite::Connection::open(state.join(wf::DATABASE_FILE))
        .unwrap()
        .execute(
            "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 2, ?1, 'session', ?3, 0)",
            rusqlite::params![effect, unit, ask.to_string()],
        )
        .unwrap();
}

pub fn in_the_shell_of(
    checkout: &Path,
    state: &Path,
    step: Option<[&str; 3]>,
    command: &str,
) -> Command {
    let mut shell = apart_from_a_surrounding_factory("sh", state);
    shell
        .args(["-c", command])
        .current_dir(checkout)
        .env("CLAUDE_PROJECT_DIR", checkout)
        .env("WF_STATE_DIR", state)
        .env(
            "WF_SUBMIT",
            format!("'{}' submit", env!("CARGO_BIN_EXE_wfactory")),
        );
    if let Some([unit, attempt, effect]) = step {
        shell
            .env("WF_UNIT", unit)
            .env("WF_ATTEMPT", attempt)
            .env("WF_EFFECT", effect);
    }
    shell
}

pub fn hooked(checkout: &Path, state: &Path, step: Option<[&str; 3]>, input: &Value) -> Output {
    let settings = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.claude/settings.json");
    let settings: Value = serde_json::from_slice(&std::fs::read(settings).unwrap()).unwrap();
    let event = input["hook_event_name"].as_str().unwrap();
    let hooks = settings["hooks"][event].as_array().unwrap();
    let [Some(command)] = hooks
        .iter()
        .flat_map(|group| group["hooks"].as_array().unwrap())
        .map(|hook| hook["command"].as_str())
        .collect::<Vec<_>>()[..]
    else {
        panic!("not one hook at {event}: {hooks:?}");
    };
    let mut shell = in_the_shell_of(checkout, state, step, command);
    for name in [
        "T3CODE_THREAD_ID",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_PID",
        "CI",
    ] {
        shell.env_remove(name);
    }
    told(shell, input)
}

pub fn logged(state: &Path, name: &str) -> Vec<Value> {
    logdb::Reader::open(&wf::log_path(state), None)
        .unwrap()
        .events(&logdb::Filter {
            name: Some(name.to_owned()),
            limit: 10,
            ..logdb::Filter::default()
        })
        .unwrap()
        .into_iter()
        .map(|event| event.fields)
        .collect()
}

pub fn told(command: Command, line: &Value) -> Output {
    told_each(command, std::slice::from_ref(line))
}

pub fn told_each(mut command: Command, lines: &[Value]) -> Output {
    use std::io::{BufRead, BufReader, Read, Write};

    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut said = BufReader::new(child.stdout.take().unwrap());
    let mut stderr = child.stderr.take().unwrap();
    let complained = std::thread::spawn(move || {
        let mut complained = Vec::new();
        stderr.read_to_end(&mut complained).unwrap();
        complained
    });
    let mut stdout = Vec::new();
    for line in lines {
        writeln!(stdin, "{line}").unwrap();
        if line.get("jsonrpc").is_some() && line.get("id").is_some() {
            said.read_until(b'\n', &mut stdout).unwrap();
        }
    }
    drop(stdin);
    said.read_to_end(&mut stdout).unwrap();
    Output {
        status: child.wait().unwrap(),
        stdout,
        stderr: complained.join().unwrap(),
    }
}
