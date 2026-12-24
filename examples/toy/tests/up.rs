#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;
use test_services::command_in_world;
use test_services::{OwnedServices, own_services};

const WAIT: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(250);

const RIGHT: [(&str, &str); 2] = [
    (
        "slugify",
        "import re\n\n\ndef slugify(text):\n    return \"-\".join(re.findall(r\"[a-z0-9]+\", text.lower()))\n",
    ),
    (
        "clamp",
        "def clamp(value, low, high):\n    return max(low, min(high, value))\n",
    ),
];

const SCOPED_RIGHT: [(&str, &str); 1] = [(
    "chunks",
    "def chunks(items, size):\n    if size < 1:\n        raise ValueError(size)\n    return [items[at:at + size] for at in range(0, len(items), size)]\n",
)];

const WORDS_FILE: &str = "src/toy/_words.py";

const WORDS: &str =
    "import re\n\n\ndef words(text):\n    return re.findall(r\"[a-z0-9]+\", text.lower())\n";

const WORDS_SLUGIFY: &str =
    "from toy._words import words\n\n\ndef slugify(text):\n    return \"-\".join(words(text))\n";

struct Kept {
    _services: Option<OwnedServices>,
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    exe: PathBuf,
    scoped: bool,
}

fn runtime_service_dir() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").expect("a systemd user session");
    PathBuf::from(runtime).join("systemd").join("user")
}

const MOST_PLANNED: i64 = 4;

fn planned_files(tail: &str, id: i64) -> [PathBuf; 3] {
    let dir = runtime_service_dir();
    let timer = format!("wf-at-{tail}-{id}.timer");
    [
        dir.join(&timer),
        dir.join("timers.target.wants").join(&timer),
        dir.join(format!("wf-at-{tail}-{id}.service")),
    ]
}

impl Kept {
    fn new(functions: &[&str]) -> Kept {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let seeded = toy::seed(&root.join("world"), functions).unwrap();
        let impls = root.join("impls");
        std::fs::create_dir_all(&impls).unwrap();
        for (name, code) in RIGHT {
            std::fs::write(impls.join(format!("{name}.py")), code).unwrap();
        }
        let worker = root.join("worker.sh");
        os::write_program(
            &worker,
            format!(
                r#"#!/bin/bash
set -eu
name=$(grep -o 'Implement the function `[a-z_]*`' "$WF_PROMPT_FILE" | head -1 | cut -d'`' -f2)
touch "{root}/started-$name"
root="{root}"
{waits}
cp "{impls}/$name.py" "src/toy/$name.py"
eval "$WF_SUBMIT --outcome done --report 'wrote $name'"
"#,
                root = root.display(),
                impls = impls.display(),
                waits = test_services::wait_in_sh!(until r#"[ ! -e "$root/hold" ] || [ -e "$root/release-$name" ]"#, "the test to release the worker"),
            ),
        )
        .unwrap();
        std::fs::write(root.join("hold"), "").unwrap();
        let mut kept = Kept {
            _services: None,
            _dir: dir,
            root,
            repo: seeded.repo,
            exe: PathBuf::from(env!("CARGO_BIN_EXE_toy")),
            scoped: false,
        };
        kept.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
        kept.own_its_services();
        kept
    }

    fn own_its_services(&mut self) {
        let tail = self.store_tail();
        let keeper = format!("wf-keeper-{tail}");
        let service_dir = runtime_service_dir();
        let mut files = vec![
            service_dir.join(format!("{keeper}.service")),
            service_dir
                .join("default.target.wants")
                .join(format!("{keeper}.service")),
        ];
        for id in 1..=MOST_PLANNED {
            files.extend(planned_files(&tail, id));
        }
        self._services = Some(own_services(
            &[
                format!("{keeper}.service"),
                format!("wf-at-{tail}-*"),
                format!("wf-{tail}-*"),
            ],
            &files,
        ));
    }

    fn scoped(functions: &[&str], needs_shared: &str, strays: &str) -> Kept {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let seeded = toy::seed(&root.join("world"), functions).unwrap();
        let impls = root.join("impls");
        std::fs::create_dir_all(&impls).unwrap();
        for (name, code) in RIGHT.iter().chain(&SCOPED_RIGHT) {
            std::fs::write(impls.join(format!("{name}.py")), code).unwrap();
        }
        std::fs::write(impls.join(format!("{needs_shared}.py")), WORDS_SLUGIFY).unwrap();
        std::fs::write(impls.join(format!("{needs_shared}.needs")), WORDS_FILE).unwrap();
        std::fs::write(impls.join("_words.py"), WORDS).unwrap();
        let worker = root.join("worker.sh");
        os::write_program(
            &worker,
            format!(
                r#"#!/bin/bash
set -eu
if grep -q 'Make this change to the shared code' "$WF_PROMPT_FILE"; then
  eval "$(grep -o 'git checkout [0-9a-f]* -- [^`]*' "$WF_PROMPT_FILE" | head -1)"
  eval "$WF_SUBMIT --outcome done --report 'brought the shared change over'"
  exit 0
fi
name=$(grep -o 'Implement the function `[a-z_]*`' "$WF_PROMPT_FILE" | head -1 | cut -d'`' -f2)
touch "{root}/started-$name"
if grep -q '{landed}' "$WF_PROMPT_FILE"; then
  landed=$(grep -o '{landed} as [0-9a-f]*' "$WF_PROMPT_FILE" | awk '{{print $NF}}')
  git merge-base --is-ancestor "$landed" HEAD
fi
if [ -e "{impls}/$name.needs" ]; then
  needed=$(cat "{impls}/$name.needs")
  [ -e "$needed" ] || cp "{impls}/$(basename "$needed")" "$needed"
fi
if [ "$name" = {strays} ] && [ ! -e "{root}/strayed" ]; then
  touch "{root}/strayed"
  echo 'a note to self' > notes.txt
else
  rm -f notes.txt
fi
cp "{impls}/$name.py" "src/toy/$name.py"
eval "$WF_SUBMIT --outcome done --report 'wrote $name'"
"#,
                root = root.display(),
                impls = impls.display(),
                landed = toy::LANDED_ON_THE_TIP,
            ),
        )
        .unwrap();
        let mut kept = Kept {
            _services: None,
            _dir: dir,
            root,
            repo: seeded.repo,
            exe: PathBuf::from(env!("CARGO_BIN_EXE_toy")),
            scoped: true,
        };
        let payload = format!(r#"{{"function":"{strays}"}}"#);
        kept.json(&[
            "tracker",
            "add",
            &format!("Write {strays}"),
            "--kind",
            toy::GATED_BY_TESTS,
            "--key",
            &format!("toy/{strays}"),
            "--payload",
            &payload,
        ]);
        kept.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
        kept.own_its_services();
        kept
    }

    fn installed(functions: &[&str]) -> Kept {
        let mut kept = Kept::new(functions);
        let bin = kept.root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(
            env!("CARGO_BIN_EXE_toy-landing-tests"),
            bin.join("toy-landing-tests"),
        )
        .unwrap();
        kept.exe = bin.join("toy");
        kept.install(b"");
        kept
    }

    fn install(&self, marked: &[u8]) {
        let mut image = std::fs::read(env!("CARGO_BIN_EXE_toy")).unwrap();
        image.extend_from_slice(marked);
        let partial = self.exe.with_file_name(".toy.partial");
        os::write_program(&partial, image).unwrap();
        std::fs::rename(&partial, &self.exe).unwrap();
    }

    fn run_build(&self) -> Value {
        self.status()["run"]["build"]["build"].clone()
    }

    fn session_job(&self) -> i64 {
        self.sql("SELECT id FROM job WHERE tag LIKE 't1.a1.s%' AND state = 'running'")
    }

    fn store_tail(&self) -> String {
        let db = rusqlite::Connection::open(self.repo.join(".wf").join("state.db")).unwrap();
        let id: String = db
            .query_row("SELECT value FROM meta WHERE key = 'store_id'", [], |row| {
                row.get(0)
            })
            .unwrap();
        let hex: String = id.chars().filter(char::is_ascii_hexdigit).collect();
        hex[hex.len() - 8..].to_owned()
    }

    fn toy(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(&self.exe, &self.root);
        command
            .args(args)
            .current_dir(&self.repo)
            .env_remove("WF_STATE_DIR")
            .env("WF_SERVICE_DIR", runtime_service_dir())
            .env("WF_USAGE_FILE", self.root.join("usage.json"))
            .env("WF_GITHUB_FILE", self.root.join("github.json"))
            .env(toy::POLL_MS_ENV, "100")
            .env("TOY_WORKER", self.root.join("worker.sh"))
            .env_remove(toy::REQUIRES_ENV)
            .env_remove(toy::KEEPER_PATH_ENV);
        if self.scoped {
            command.env(toy::SCOPES_ENV, "1");
        } else {
            command.env_remove(toy::SCOPES_ENV);
        }
        command
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut with_json = vec!["--json"];
        with_json.extend_from_slice(args);
        let output = self.toy(&with_json).output().unwrap();
        assert!(output.status.success(), "toy {args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn status(&self) -> Value {
        self.json(&["status"])
    }

    fn release(&self) {
        std::fs::remove_file(self.root.join("hold")).unwrap();
    }

    fn release_only(&self, name: &str) {
        std::fs::write(self.root.join(format!("release-{name}")), "").unwrap();
    }

    fn landed(&self) -> i64 {
        let output = Command::new("git")
            .args(["rev-list", "--count", "origin/main"])
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    fn started(&self, name: &str) -> bool {
        self.root.join(format!("started-{name}")).exists()
    }

    fn lane(&self, lane: &str) -> Value {
        self.status()["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|line| line["lane"] == lane)
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn goal_lane(&self) -> Value {
        self.status()["goal_lanes"][0].clone()
    }

    fn id_of(&self, function: &str) -> i64 {
        self.sql(&format!(
            "SELECT id FROM unit WHERE key LIKE '%/{function}'"
        ))
    }

    fn unit(&self, id: i64) -> Value {
        self.json(&["tracker", "list"])
            .as_array()
            .unwrap()
            .iter()
            .find(|unit| unit["id"] == id)
            .cloned()
            .unwrap()
    }

    fn sql(&self, query: &str) -> i64 {
        let db = rusqlite::Connection::open(self.repo.join(".wf").join("state.db")).unwrap();
        db.query_row(query, [], |row| row.get(0)).unwrap()
    }

    fn journal(&self, change: &str) {
        let mut db = rusqlite::Connection::open(self.repo.join(".wf").join("state.db")).unwrap();
        db.busy_handler(Some(os::retry_while_busy)).unwrap();
        assert_eq!(db.execute(change, []).unwrap(), 1, "{change}");
    }

    fn outputs(&self) -> String {
        let state = self.repo.join(".wf");
        let mut files = vec![state.join("keeper.out")];
        if let Ok(entries) = std::fs::read_dir(state.join("jobs")) {
            let mut jobs: Vec<PathBuf> = entries.map(|entry| entry.unwrap().path()).collect();
            jobs.sort();
            files.extend(jobs);
        }
        let mut text = format!("status: {}\n{}", self.status(), self.units());
        for file in files {
            let content = std::fs::read_to_string(&file).unwrap_or_default();
            let tail: Vec<&str> = content.lines().rev().take(15).collect();
            text.push_str(&format!("--- {}\n", file.display()));
            for line in tail.into_iter().rev() {
                text.push_str(line);
                text.push('\n');
            }
        }
        text
    }

    fn units(&self) -> String {
        let tail = self.store_tail();
        let shown = Command::new("systemctl")
            .args([
                "--user",
                "show",
                "-p",
                "Id,LoadState,ActiveState,SubState,Result,MainPID,ExecMainCode,ExecMainStatus,NRestarts",
                &format!("wf-keeper-{tail}.service"),
                &format!("wf-{tail}-*.service"),
            ])
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
            .unwrap_or_else(|error| format!("systemctl show failed: {error}\n"));
        format!("--- systemd\n{shown}")
    }

    fn closed(&self) -> bool {
        self.status()["run"].is_null()
    }
}

fn has_a_process(job: &str) -> bool {
    let shown = Command::new("systemctl")
        .args([
            "--user",
            "show",
            "-p",
            "ActiveState,MainPID",
            &format!("{job}.service"),
        ])
        .output()
        .unwrap();
    assert!(shown.status.success(), "{shown:?}");
    let shown = String::from_utf8(shown.stdout).unwrap();
    shown.lines().any(|line| line == "ActiveState=active")
        && !shown.lines().any(|line| line == "MainPID=0")
}

fn kill(kept: &Kept, job: &str) {
    until(
        kept,
        &format!("{job} has a process, as a kill before that signals nothing"),
        || has_a_process(job),
    );
    let killed = Command::new("systemctl")
        .args(["--user", "kill", "--signal=KILL", &format!("{job}.service")])
        .output()
        .unwrap();
    assert!(killed.status.success(), "{killed:?}");
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on real services measures its deadline on the clock"
)]
fn until(kept: &Kept, what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < WAIT,
            "still waiting after {WAIT:?}: {what}\n{}",
            kept.outputs()
        );
        std::thread::sleep(POLL);
    }
}

fn job_of(line: &Value) -> String {
    line["job"].as_str().unwrap_or_default().to_owned()
}

fn running(line: &Value) -> bool {
    line["running"] == true
}

#[test]
fn a_killed_lane_is_started_again_and_resumes_its_claim() {
    let kept = Kept::new(&["slugify"]);
    let up = kept.json(&["up", "--lanes", "1"]);
    assert_eq!(up["new"], true, "{up}");
    until(&kept, "the session starts", || kept.started("slugify"));
    let first = kept.lane("lane-1");
    assert_eq!(first["unit"], 1, "{first}");
    kill(&kept, &job_of(&first));
    until(&kept, "lane-1 is started again", || {
        let line = kept.lane("lane-1");
        running(&line) && job_of(&line) != job_of(&first)
    });
    kept.release();
    until(&kept, "the unit lands", || kept.unit(1)["state"] == "done");
    assert_eq!(
        kept.unit(1)["attempt"],
        1,
        "the restarted lane resumed the claim"
    );
    kept.json(&["down"]);
    until(&kept, "the run closes", || kept.closed());
    until(
        &kept,
        "the keeper starts once more after closing, so an up that came as it exited is kept",
        || {
            std::fs::read_to_string(kept.repo.join(".wf").join("keeper.out"))
                .unwrap_or_default()
                .contains("kept=NoRun")
        },
    );
}

#[test]
fn a_lane_killed_twice_quickly_stays_down_and_the_run_says_why() {
    let kept = Kept::new(&["slugify"]);
    kept.json(&["up", "--lanes", "1"]);
    let mut seen = Vec::new();
    for _ in 0..2 {
        until(&kept, "lane-1 runs", || {
            let line = kept.lane("lane-1");
            running(&line) && !seen.contains(&job_of(&line))
        });
        let job = job_of(&kept.lane("lane-1"));
        kill(&kept, &job);
        seen.push(job);
    }
    until(&kept, "lane-1 is left down", || {
        kept.lane("lane-1")["left_down"].is_string()
    });
    let line = kept.lane("lane-1");
    assert!(!running(&line), "{line}");
    let why = line["left_down"].as_str().unwrap();
    assert!(why.contains("lane-1 died 2 times within"), "{why}");
    assert!(why.contains("signal 9"), "{why}");
    let human = kept.toy(&["status"]).output().unwrap();
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("left down: lane-1 died 2 times"), "{human}");
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

#[test]
fn down_lets_a_running_session_finish() {
    let kept = Kept::new(&["slugify"]);
    kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the session starts", || kept.started("slugify"));
    let down = kept.json(&["down"]);
    assert_eq!(down["now"], false, "{down}");
    std::thread::sleep(Duration::from_secs(5));
    assert!(!kept.closed(), "a session is still running");
    assert_eq!(kept.unit(1)["state"], "claimed");
    kept.release();
    until(&kept, "the run closes", || kept.closed());
    let unit = kept.unit(1);
    assert_eq!(
        (&unit["state"], &unit["attempt"]),
        (&"done".into(), &1.into()),
        "{unit}"
    );
}

#[test]
fn down_now_stops_the_session_keeps_its_work_and_does_not_count_the_attempt() {
    let kept = Kept::new(&["slugify"]);
    kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the session starts", || kept.started("slugify"));
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
    let unit = kept.unit(1);
    assert_eq!(
        (&unit["state"], &unit["attempt"]),
        (&"queued".into(), &1.into()),
        "{unit}"
    );
    assert_eq!(
        kept.sql("SELECT count(*) FROM attempt_not_counted WHERE unit = 1 AND attempt = 1"),
        1
    );
    assert_eq!(
        kept.sql("SELECT count(*) FROM job WHERE tag LIKE 't1.a1.s%' AND state = 'stopped'"),
        1,
        "the session was stopped"
    );
}

#[test]
fn changing_lanes_on_an_open_run_adds_and_removes_lanes() {
    let kept = Kept::new(&["slugify"]);
    kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the session starts", || kept.started("slugify"));
    let changed = kept.json(&["up", "--lanes", "3"]);
    assert_eq!(
        (&changed["new"], &changed["run"]["lanes"]),
        (&false.into(), &3.into())
    );
    until(&kept, "three lanes run", || {
        ["lane-1", "lane-2", "lane-3"]
            .iter()
            .all(|lane| running(&kept.lane(lane)))
    });
    kept.json(&["up", "--lanes", "1"]);
    until(&kept, "lanes 2 and 3 stop", || {
        ["lane-2", "lane-3"]
            .iter()
            .all(|lane| !running(&kept.lane(lane)))
    });
    assert!(running(&kept.lane("lane-1")), "lane-1 keeps its claim");
    assert_eq!(kept.lane("lane-1")["unit"], 1);
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

#[test]
fn a_refused_first_up_leaves_no_copy_for_a_keeper_that_never_starts() {
    let kept = Kept::new(&["slugify"]);
    let refused = kept.toy(&["up"]).output().unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("up needs --lanes"),
        "{refused:?}"
    );
    let dir = kept.repo.join(".wf/run");
    assert!(
        !dir.exists() || std::fs::read_dir(dir).unwrap().next().is_none(),
        "a refused up must discard its copy"
    );
}

#[test]
fn up_refuses_a_required_worker_the_keepers_path_cannot_run_and_leaves_an_open_run_as_it_was() {
    let kept = Kept::new(&["slugify"]);
    let bin = kept.root.join("fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("fake-worker");
    let ran = kept.root.join("fake-worker-ran");
    os::write_program_with_mode(
        &fake,
        format!("#!/bin/sh\ntouch {}\n", ran.display()),
        0o644,
    )
    .unwrap();
    let inherited = std::env::var("PATH").unwrap();
    let with_bin = format!("{}:{inherited}", bin.display());
    let requiring = |path: &str, keeper_path: Option<&str>, args: &[&str]| {
        let mut command = kept.toy(args);
        command
            .env(toy::REQUIRES_ENV, "fake-worker")
            .env("PATH", path);
        if let Some(keeper_path) = keeper_path {
            command.env(toy::KEEPER_PATH_ENV, keeper_path);
        }
        command.output().unwrap()
    };
    let refused = |path: &str, args: &[&str]| {
        let output = requiring(path, None, args);
        assert!(!output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    let service_files = || {
        std::fs::read_dir(runtime_service_dir())
            .map(|entries| {
                entries
                    .filter(|entry| {
                        entry
                            .as_ref()
                            .unwrap()
                            .file_name()
                            .to_string_lossy()
                            .contains(&kept.store_tail())
                    })
                    .count()
            })
            .unwrap_or(0)
    };

    for args in [&["up", "--dry-run"][..], &["up", "--lanes", "1"]] {
        let missing = refused(&inherited, args);
        assert!(
            missing.contains("requires fake-worker") && missing.contains(".env(\"PATH\""),
            "{args:?}: {missing}"
        );
        let unexecutable = refused(&with_bin, args);
        assert!(
            unexecutable.contains(&format!("chmod +x {}", fake.display())),
            "{args:?}: {unexecutable}"
        );
    }
    assert!(kept.closed(), "a refused up opens no run");
    assert_eq!(service_files(), 0, "a refused up installs no keeper");
    assert_eq!(
        kept.unit(1)["state"],
        "queued",
        "a refused up claims no unit"
    );

    os::write_program(&fake, std::fs::read(&fake).unwrap()).unwrap();
    let previewed = requiring(&with_bin, None, &["--json", "up", "--dry-run"]);
    assert!(previewed.status.success(), "{previewed:?}");
    let overridden = requiring(
        &inherited,
        Some(&with_bin),
        &["--json", "up", "--lanes", "1"],
    );
    assert!(overridden.status.success(), "{overridden:?}");
    let opened: Value = serde_json::from_slice(&overridden.stdout).unwrap();
    assert!(!ran.exists(), "checking a requirement never runs it");

    let moved = refused(&inherited, &["up", "--lanes", "2"]);
    assert!(moved.contains("requires fake-worker"), "{moved}");
    let run = kept.status()["run"].clone();
    assert_eq!(
        (&run["id"], &run["lanes"]),
        (&opened["run"]["id"], &1.into()),
        "a refused up leaves the open run as it was"
    );
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

#[test]
fn a_factory_that_never_asks_github_starts_with_no_gh_on_its_path() {
    let kept = Kept::new(&["slugify"]);
    let bin = kept.root.join("no-gh");
    std::fs::create_dir_all(&bin).unwrap();
    let inherited = std::env::var_os("PATH").unwrap();
    for tool in ["bash", "env", "git", "sh", "systemctl", "systemd-run"] {
        let found = std::env::split_paths(&inherited)
            .map(|dir| dir.join(tool))
            .find(|path| path.exists())
            .unwrap();
        std::os::unix::fs::symlink(found, bin.join(tool)).unwrap();
    }
    for args in [&["up", "--dry-run"][..], &["up", "--lanes", "1"]] {
        let output = kept.toy(args).env("PATH", &bin).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

#[test]
fn a_keeper_service_is_installed_once_and_left_alone_when_its_text_is_the_same() {
    let kept = Kept::new(&["slugify"]);
    let first = kept.json(&["up", "--lanes", "1"]);
    assert_eq!(first["installed"], "new", "{first}");
    let again = kept.json(&["up", "--lanes", "1"]);
    assert_eq!(again["installed"], "unchanged", "{again}");
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
    assert!(
        Path::new(&runtime_service_dir())
            .join(format!("{}.service", first["keeper"].as_str().unwrap()))
            .exists()
    );
}

#[test]
fn only_up_migrates_a_store_whose_run_is_open_on_another_build() {
    const OLDER: &str = "run_stack_lander";
    let kept = Kept::new(&["slugify"]);
    let state = kept.repo.join(".wf");
    let db = state.join("state.db");
    let schema = || kept.sql("SELECT user_version FROM pragma_user_version");

    store::rewrite_as_of(&db, OLDER).unwrap();
    let older = schema();
    assert!(older < store::SCHEMA_VERSION);
    kept.status();
    assert_eq!(
        schema(),
        store::SCHEMA_VERSION,
        "with no run open, status migrates"
    );

    let other = os::Build::of(b"other");
    kept.journal(&format!(
        "INSERT INTO run (started_at, upped_at, lanes, grace_ms, build, build_at) VALUES (0, 0, 1, 0, '{}', 0)",
        other.hex()
    ));
    store::rewrite_as_of(&db, OLDER).unwrap();
    for args in [&["status"][..], &["job", "list"], &["mcp"]] {
        let refused = kept
            .toy(args)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8(refused.stderr).unwrap();
        assert!(!refused.status.success(), "{args:?}: {said}");
        for part in [
            format!("open on wf build {other}"),
            format!("at schema version {older}"),
            format!("understands schema {}", store::SCHEMA_VERSION),
            String::from("run up from this wf build"),
            String::from("WF_STATE_DIR"),
        ] {
            assert!(said.contains(&part), "{args:?}: {part}: {said}");
        }
        assert_eq!(schema(), older, "{args:?}");
    }

    let manifest = kept.repo.join("examples/toy/Cargo.toml");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, "").unwrap();
    kept.json(&["mcp", "--install"]);
    let release = kept.repo.join("target/release/toy");
    std::fs::create_dir_all(release.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&kept.exe, &release).unwrap();
    let runs_copy = state.join("run/0a/toy");
    std::fs::create_dir_all(runs_copy.parent().unwrap()).unwrap();
    os::write_program(&runs_copy, "#!/bin/sh\necho \"the run's copy: $*\"\n").unwrap();
    let launched = || {
        let started = command_in_world("sh", &kept.root)
            .arg("examples/toy/mcp.sh")
            .current_dir(&kept.repo)
            .env_remove("WF_STATE_DIR")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        String::from_utf8(started.stdout).unwrap()
    };
    assert_eq!(launched(), "the run's copy: mcp\n");
    assert_eq!(schema(), older);

    let preview = kept.json(&["up", "--dry-run"]);
    assert_eq!(preview["run_build"], other.hex(), "{preview}");
    assert_eq!(schema(), older, "up --dry-run reads a copy");
    let mistyped = kept
        .toy(&["up", "--hand-back", "--kind", "missing=1"])
        .output()
        .unwrap();
    assert!(!mistyped.status.success(), "{mistyped:?}");
    assert_eq!(schema(), older, "an up that is refused strands no run");

    let up = kept.json(&["up"]);
    assert_eq!(up["moves"], true, "{up}");
    assert_eq!(schema(), store::SCHEMA_VERSION);
    until(&kept, "the keeper moves the run onto this wf build", || {
        kept.run_build() == up["build"]
    });
    assert_eq!(
        launched(),
        "",
        "the release build opens the migrated store and is started first"
    );
}

#[test]
fn up_from_a_newly_installed_build_moves_a_lane_and_its_session_runs_on_as_the_same_job() {
    let kept = Kept::installed(&["slugify"]);
    let first = kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the session starts", || kept.started("slugify"));
    until(&kept, "the keeper names its wf build on the run", || {
        kept.run_build() == first["build"]
    });
    let held = kept.lane("lane-1");
    assert_eq!(held["unit"], 1, "{held}");
    let session = kept.session_job();
    assert!(kept.status()["on_another_build"].is_null());
    kept.install(b"another build");
    let apart = kept.status()["on_another_build"].clone();
    assert_eq!(apart["run"], first["build"], "{apart}");
    assert_ne!(apart["installed"], first["build"], "{apart}");
    let human = String::from_utf8(kept.toy(&["status"]).output().unwrap().stdout).unwrap();
    assert!(
        human.starts_with("the installed wf build ") && human.contains("up moves them onto it"),
        "{human}"
    );
    let old = kept
        .repo
        .join(".wf/run")
        .join(first["build"].as_str().unwrap());
    let moved = kept.json(&["up", "--lanes", "1"]);
    assert_eq!(
        (&moved["moves"], &moved["installed"], &moved["build"]),
        (&true.into(), &"changed".into(), &apart["installed"]),
        "{moved}"
    );
    let way_back = PathBuf::from(moved["way_back"]["dir"].as_str().unwrap());
    assert_eq!(moved["way_back"]["build"], first["build"], "{moved}");
    assert_eq!(kept.status()["way_back"], moved["way_back"]);
    until(
        &kept,
        "the keeper moves the run onto the installed wf build",
        || kept.run_build() == apart["installed"],
    );
    until(
        &kept,
        "lane-1 is started again from the installed wf build",
        || {
            let line = kept.lane("lane-1");
            running(&line) && job_of(&line) != job_of(&held)
        },
    );
    assert!(kept.status()["on_another_build"].is_null());
    assert_eq!(
        kept.session_job(),
        session,
        "the session runs on as the same job under the lane that came back"
    );
    let again = kept.json(&["up", "--lanes", "1"]);
    assert_eq!(again["moves"], false, "{again}");
    assert!(
        old.join("toy").exists(),
        "the session still needs its submit command"
    );
    kept.release();
    until(&kept, "the unit lands", || kept.unit(1)["state"] == "done");
    until(
        &kept,
        "the old wf build is removed after the session ends",
        || !old.exists(),
    );
    let listed = command_in_world(way_back.join("toy"), &kept.root)
        .args(["--json", "tracker", "list"])
        .current_dir(&kept.repo)
        .env("WF_STATE_DIR", &way_back)
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(
        (&listed[0]["id"], &listed[0]["state"]),
        (&1.into(), &"claimed".into()),
        "the wf build kept opens the store kept and lists the units as they stood at the move: {listed}"
    );
    assert_eq!(kept.unit(1)["attempt"], 1);
    assert_eq!(
        kept.sql("SELECT count(*) FROM effect WHERE unit = 1 AND kind = 'session'"),
        1,
        "one session did the unit's work"
    );
    assert_eq!(
        kept.sql("SELECT count(*) FROM attempt_not_counted"),
        0,
        "nothing was handed back"
    );
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

fn environment_of(job: &str) -> String {
    let shown = Command::new("systemctl")
        .args(["--user", "show", "-p", "Environment"])
        .arg(format!("{job}.service"))
        .output()
        .unwrap();
    assert!(shown.status.success(), "{shown:?}");
    String::from_utf8(shown.stdout).unwrap()
}

#[test]
fn up_with_a_changed_setting_or_path_on_the_same_build_starts_the_lane_again_with_it_and_its_session_runs_on()
 {
    let kept = Kept::new(&["slugify"]);
    let first = kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the session starts", || kept.started("slugify"));
    until(&kept, "the keeper names its wf build on the run", || {
        kept.run_build() == first["build"]
    });
    let session = kept.session_job();
    let bin = kept.root.join("another-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let inherited = std::env::var("PATH").unwrap();
    let path = format!("{}:{inherited}", bin.display());
    let up = |poll: &str, path: &str, more: &[&str]| -> Value {
        let output = kept
            .toy(&[&["--json", "up"], more].concat())
            .env(toy::POLL_MS_ENV, poll)
            .env("PATH", path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let named = ["--change-setting", toy::POLL_MS_ENV];
    let new_poll = format!("{}=150", toy::POLL_MS_ENV);
    let new_path = format!("PATH={path}");
    for (upped_path, more, passed) in [(&inherited, &named[..], &new_poll), (&path, &[], &new_path)]
    {
        let before = job_of(&kept.lane("lane-1"));
        assert!(!environment_of(&before).contains(passed.as_str()));
        let changed = up("150", upped_path, more);
        assert_eq!(
            (&changed["moves"], &changed["restarts"]),
            (&false.into(), &true.into()),
            "{changed}"
        );
        until(&kept, "lane-1 is started again", || {
            let line = kept.lane("lane-1");
            running(&line) && job_of(&line) != before
        });
        let line = kept.lane("lane-1");
        assert!(environment_of(&job_of(&line)).contains(passed.as_str()));
        assert_eq!(line["unit"], 1, "it resumes its claim: {line}");
        assert_eq!(kept.session_job(), session, "the same session runs on");
    }
    let last = job_of(&kept.lane("lane-1"));
    let same = up("150", &path, &[]);
    assert_eq!(
        (&same["restarts"], &same["installed"]),
        (&false.into(), &"unchanged".into()),
        "{same}"
    );
    kept.release();
    until(&kept, "the unit lands", || kept.unit(1)["state"] == "done");
    assert_eq!(
        job_of(&kept.lane("lane-1")),
        last,
        "an up that changes nothing restarts no lane"
    );
    assert_eq!(kept.unit(1)["attempt"], 1);
    assert_eq!(kept.sql("SELECT count(*) FROM attempt_not_counted"), 0);
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

#[test]
fn an_up_killed_before_systemd_read_the_changed_setting_is_finished_by_the_next_up() {
    let kept = Kept::new(&["slugify"]);
    let bin = kept.root.join("systemctl-that-kills");
    std::fs::create_dir_all(&bin).unwrap();
    let kills = kept.root.join("kills-up");
    let inherited = std::env::var("PATH").unwrap();
    os::write_program(
        bin.join("systemctl"),
        format!(
            "#!/bin/sh\ncase \"$*\" in *daemon-reload*) if [ -e '{kills}' ]; then rm '{kills}'; kill -9 $PPID; exit 1; fi;; esac\nPATH='{inherited}' exec systemctl \"$@\"\n",
            kills = kills.display()
        ),
    )
    .unwrap();
    let path = format!("{}:{inherited}", bin.display());
    let up = |poll: &str, more: &[&str]| {
        kept.toy(&[&["--json", "up"], more].concat())
            .env(toy::POLL_MS_ENV, poll)
            .env("PATH", &path)
            .output()
            .unwrap()
    };
    let read = |output: std::process::Output| -> Value {
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    read(up("100", &["--lanes", "1"]));
    until(&kept, "the session starts", || kept.started("slugify"));
    let before = job_of(&kept.lane("lane-1"));
    let new_poll = format!("{}=150", toy::POLL_MS_ENV);
    assert!(!environment_of(&before).contains(&new_poll));

    std::fs::write(&kills, "").unwrap();
    let killed = up("150", &["--change-setting", toy::POLL_MS_ENV]);
    assert!(!killed.status.success() && !kills.exists(), "{killed:?}");
    assert_eq!(job_of(&kept.lane("lane-1")), before);

    let finished = read(up("150", &[]));
    assert_eq!(
        (&finished["installed"], &finished["restarts"]),
        (&"unchanged".into(), &true.into()),
        "{finished}"
    );
    until(&kept, "lane-1 is started again", || {
        let line = kept.lane("lane-1");
        running(&line) && job_of(&line) != before
    });
    let environment = environment_of(&job_of(&kept.lane("lane-1")));
    assert!(environment.contains(&new_poll), "{environment}");
    let same = read(up("150", &[]));
    assert_eq!(same["restarts"], false, "{same}");
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

#[test]
fn up_back_returns_a_run_to_the_build_it_left_whose_lane_finishes_what_the_new_build_began() {
    let kept = Kept::installed(&["slugify", "clamp"]);
    let schema = || kept.sql("SELECT user_version FROM pragma_user_version");
    let first = kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the first session starts", || {
        kept.started("slugify")
    });
    let (older, before) = (schema(), kept.landed());
    kept.install(b"another build");
    let moved = kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the run moves onto the new wf build", || {
        kept.run_build() == moved["build"]
    });
    kept.release_only("slugify");
    until(
        &kept,
        "the new wf build starts a session of its own",
        || kept.unit(1)["state"] == "done" && kept.started("clamp"),
    );
    let landed = kept.landed();
    assert_eq!(landed, before + 1);
    let of_the_new_build = kept.lane("lane-1");
    let states = |line: &Value| -> Vec<(i64, String)> {
        line["units"]
            .as_array()
            .unwrap()
            .iter()
            .map(|unit| {
                (
                    unit["unit"].as_i64().unwrap(),
                    unit["then"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let expected = [(1, String::from("done")), (2, String::from("queued"))];
    let preview = kept.json(&["up", "--back", "--dry-run"]);
    assert_eq!(states(&preview), expected, "{preview}");
    assert_eq!(kept.run_build(), moved["build"]);

    let back = kept.json(&[
        "--by",
        "overseer",
        "up",
        "--back",
        "--note",
        "it breaks landing",
    ]);
    assert_eq!(states(&back), expected, "{back}");
    assert_eq!(back["to"], first["build"], "{back}");
    assert_eq!(schema(), older);
    assert!(!has_a_process(&job_of(&of_the_new_build)));
    assert_eq!(
        kept.sql("SELECT count(*) FROM job WHERE tag LIKE 't2.a1.%' AND ended_at IS NULL"),
        0,
        "no session of the new wf build is left running"
    );
    kept.release();
    until(&kept, "the kept wf build lands the other unit", || {
        kept.sql("SELECT count(*) FROM unit WHERE id = 2 AND state = 'done'") == 1
    });
    assert_eq!(kept.sql("SELECT attempt FROM unit WHERE id = 1"), 1);
    assert_eq!(kept.sql("SELECT attempt FROM unit WHERE id = 2"), 2);
    assert_eq!(kept.landed(), landed + 1, "nothing landed twice");
    assert_eq!(
        schema(),
        older,
        "the wf build it went back to is the one that runs"
    );
    let build: String = {
        let db = rusqlite::Connection::open(kept.repo.join(".wf/state.db")).unwrap();
        db.query_row("SELECT build FROM run", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(first["build"], build.as_str());
    let again = kept.toy(&["up", "--back"]).output().unwrap();
    assert!(!again.status.success(), "{again:?}");
    let said = String::from_utf8(again.stderr).unwrap();
    assert!(said.contains("up --back changed nothing"), "{said}");
}

#[test]
fn up_onto_a_build_that_would_hand_a_session_back_lists_it_and_moves_nothing_until_told_to_hand_it_back()
 {
    let kept = Kept::installed(&["slugify"]);
    let first = kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the session starts", || kept.started("slugify"));
    until(&kept, "the keeper names its wf build on the run", || {
        kept.run_build() == first["build"]
    });
    let same = kept.json(&["up", "--lanes", "1", "--dry-run"]);
    assert_eq!(same["moves"], false, "{same}");
    assert_eq!(same["in_flight"][0]["fate"], "carries_on", "{same}");
    kept.install(b"another build");
    let session_step =
        kept.sql("SELECT seq FROM effect WHERE unit = 1 AND attempt = 1 AND kind = 'session'");
    kept.journal(
        "UPDATE effect SET input = json_set(input, '$.prompt', 'the words it began with') WHERE unit = 1 AND kind = 'session'",
    );
    let copies = || {
        std::fs::read_dir(kept.repo.join(".wf/run"))
            .unwrap()
            .count()
    };
    let reworded = kept.json(&["up", "--lanes", "1", "--dry-run"]);
    assert_eq!(copies(), 1, "a dry run must leave only the current copy");
    assert_eq!(
        (&reworded["moves"], &reworded["hands_back"]),
        (&true.into(), &0.into()),
        "{reworded}"
    );
    assert_eq!(
        (
            &reworded["in_flight"][0]["fate"],
            &reworded["in_flight"][0]["step"]
        ),
        (&"keeps_its_session".into(), &session_step.into()),
        "{reworded}"
    );
    kept.journal(
        "UPDATE effect SET input = json_set(input, '$.time_limit', 'PT1M') WHERE unit = 1 AND kind = 'session'",
    );
    let refused = kept.toy(&["up", "--lanes", "1"]).output().unwrap();
    let said = String::from_utf8_lossy(&refused.stdout);
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success(), "{said}\n{error}");
    assert!(
        said.contains(&format!(
            "is handed back at step {session_step} and starts over"
        )) && said.contains("its session has run"),
        "{said}"
    );
    assert!(error.contains("--hand-back"), "{error}");
    assert_eq!(
        kept.run_build(),
        first["build"],
        "up moved nothing while it would hand a session back"
    );
    assert_eq!(
        copies(),
        1,
        "a refused move must leave only the current copy"
    );
    let moved = kept.json(&["up", "--lanes", "1", "--hand-back"]);
    assert_eq!(moved["moves"], true, "{moved}");
    assert_eq!(moved["in_flight"][0]["fate"], "handed_back", "{moved}");
    until(
        &kept,
        "the lane on the installed wf build hands the session back",
        || kept.sql("SELECT count(*) FROM attempt_not_counted WHERE unit = 1 AND attempt = 1") == 1,
    );
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

#[test]
fn rebuilding_in_the_checkout_moves_neither_a_restarted_keeper_nor_the_members_it_restarts() {
    let kept = Kept::installed(&["slugify"]);
    let first = kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the session starts", || kept.started("slugify"));
    until(&kept, "the keeper names its wf build on the run", || {
        kept.run_build() == first["build"]
    });
    let held = kept.lane("lane-1");
    kept.install(b"another build");
    let installed = kept.status()["on_another_build"]["installed"].clone();
    assert!(installed.is_string());
    let keeper = first["keeper"].as_str().unwrap();
    until(&kept, "the lander runs", || {
        running(&kept.status()["lander"])
    });
    let lander = job_of(&kept.status()["lander"]);
    kill(&kept, keeper);
    kill(&kept, &job_of(&held));
    kill(&kept, &lander);
    until(
        &kept,
        "the new keeper starts the lane and lander again",
        || {
            let lane = kept.lane("lane-1");
            let next = &kept.status()["lander"];
            running(&lane)
                && job_of(&lane) != job_of(&held)
                && running(next)
                && job_of(next) != lander
        },
    );
    assert_eq!(kept.run_build(), first["build"], "only up moves the run");
    assert_eq!(kept.status()["on_another_build"]["installed"], installed);
    let image = kept
        .repo
        .join(".wf/run")
        .join(first["build"].as_str().unwrap())
        .join("toy");
    let service =
        std::fs::read_to_string(runtime_service_dir().join(format!("{keeper}.service"))).unwrap();
    assert!(
        service.contains(&format!("ExecStart=\"{}\"", image.display())),
        "{service}"
    );
    assert_eq!(
        kept.sql(&format!("SELECT count(*) FROM job WHERE tag LIKE 'run%.m%.n%' AND json_extract(spec, '$.command[0]') = '{}'", image.display())),
        4,
        "both starts of the lane and lander must use the run's copy"
    );
    kept.release();
    until(&kept, "the unit lands", || kept.unit(1)["state"] == "done");
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

impl Kept {
    fn landing_checks(&self, unit: i64) -> Vec<String> {
        let db = rusqlite::Connection::open(self.repo.join(".wf").join("state.db")).unwrap();
        let mut names: Vec<String> = db
            .prepare(
                "SELECT DISTINCT json_extract(input, '$.name') FROM effect
                 WHERE unit = ?1 AND kind = 'check'
                   AND attempt = (SELECT max(attempt) FROM effect WHERE unit = ?1 AND kind = 'rebase')
                   AND seq > (SELECT min(seq) FROM effect WHERE unit = ?1 AND kind = 'rebase'
                              AND attempt = (SELECT max(attempt) FROM effect WHERE unit = ?1 AND kind = 'rebase'))",
            )
            .unwrap()
            .query_map([unit], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        names.sort();
        names
    }

    fn scope_lander_jobs(&self, scope: &str) -> Vec<(String, Value)> {
        let db = rusqlite::Connection::open(self.repo.join(".wf").join("state.db")).unwrap();
        let jobs: Vec<(String, String, Option<String>)> = db
            .prepare("SELECT state, spec, ending FROM job ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        jobs.into_iter()
            .filter(|(_, spec, _)| {
                let spec: Value = serde_json::from_str(spec).unwrap();
                let command: Vec<&str> = spec["command"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|arg| arg.as_str().unwrap())
                    .collect();
                command
                    .windows(3)
                    .any(|three| three == ["lander", "--scope", scope])
            })
            .map(|(state, _, ending)| {
                (
                    state,
                    ending.map_or(Value::Null, |ending| serde_json::from_str(&ending).unwrap()),
                )
            })
            .collect()
    }

    fn candidate_text(&self, unit: i64, column: &str) -> String {
        let db = rusqlite::Connection::open(self.repo.join(".wf").join("state.db")).unwrap();
        db.query_row(
            &format!("SELECT {column} FROM candidate WHERE unit = ?1 ORDER BY id DESC LIMIT 1"),
            [unit],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn note_of(&self, unit: i64, says: &str) -> i64 {
        let db = rusqlite::Connection::open(self.repo.join(".wf").join("state.db")).unwrap();
        db.query_row(
            "SELECT count(*) FROM transition WHERE machine = 'unit' AND subject = ?1 AND instr(note, ?2) > 0",
            rusqlite::params![unit, says],
            |row| row.get(0),
        )
        .unwrap()
    }
}

#[test]
fn with_scopes_each_unit_lands_through_its_scopes_lander_and_a_shared_change_is_a_child_the_shared_lander_lands_first()
 {
    let kept = Kept::scoped(&["slugify", "clamp", "chunks"], "slugify", "chunks");
    let units = kept.json(&["tracker", "list"]);
    let id_of = |key: &str| {
        units
            .as_array()
            .unwrap()
            .iter()
            .find(|unit| unit["key"] == key)
            .unwrap()["id"]
            .as_i64()
            .unwrap()
    };
    let (chunks, slugify, clamp) = (
        id_of("toy/chunks"),
        id_of("toy/slugify"),
        id_of("toy/clamp"),
    );
    let up = kept.json(&["up", "--lanes", "2"]);
    let seedable: Vec<&str> = toy::every_function()
        .map(|function| function.name)
        .collect();
    assert_eq!(
        up["unit_scopes"],
        serde_json::json!(seedable),
        "every function toy::seed accepts needs a scope, or its unit goes to the owner: declare them from toy::every_function() in with_scopes: {up}"
    );
    until(&kept, "every function lands", || {
        [chunks, slugify, clamp]
            .iter()
            .all(|id| kept.unit(*id)["state"] == "done")
    });
    let all = kept.json(&["tracker", "list"]);
    let shared: Vec<&Value> = all
        .as_array()
        .unwrap()
        .iter()
        .filter(|unit| unit["kind"] == toy::SHARED_CHANGE)
        .collect();
    assert_eq!(shared.len(), 1, "{all}");
    assert_eq!(shared[0]["state"], "done", "{all}");
    let shared = shared[0]["id"].as_i64().unwrap();
    assert!(
        kept.sql(&format!(
            "SELECT count(*) FROM child WHERE parent = {slugify} AND unit = {shared}"
        )) == 1,
        "slugify filed the shared change as its child"
    );
    let shared_landed = kept.candidate_text(shared, "landed");
    let slugify_checked = kept.candidate_text(slugify, "commit_sha");
    let stands_on = Command::new("git")
        .args([
            "merge-base",
            "--is-ancestor",
            &shared_landed,
            &slugify_checked,
        ])
        .current_dir(&kept.repo)
        .status()
        .unwrap();
    assert!(
        stands_on.success(),
        "slugify's candidate was made on top of the landed shared change {shared_landed}"
    );
    let fresh = kept.root.join("fresh");
    let cloned = Command::new("git")
        .args(["clone", "-q"])
        .arg(kept.root.join("world").join("origin.git"))
        .arg(&fresh)
        .output()
        .unwrap();
    assert!(cloned.status.success(), "{cloned:?}");
    assert!(fresh.join(WORDS_FILE).exists());
    assert!(!fresh.join("notes.txt").exists());
    let suite = Command::new("python3")
        .args([
            "-m",
            "unittest",
            "-q",
            "tests.test_slugify",
            "tests.test_clamp",
            "tests.test_chunks",
        ])
        .current_dir(&fresh)
        .output()
        .unwrap();
    assert!(suite.status.success(), "{suite:?}");

    let mut every_scope: Vec<String> = seedable
        .iter()
        .map(|name| format!("{name} tests if written"))
        .chain([String::from(toy::COMPILES_CHECK)])
        .collect();
    every_scope.sort();
    assert_eq!(
        kept.landing_checks(shared),
        every_scope,
        "{}",
        kept.outputs()
    );
    for (id, name) in [(slugify, "slugify"), (clamp, "clamp"), (chunks, "chunks")] {
        assert_eq!(
            kept.landing_checks(id),
            [format!("{name} tests if written")],
            "{name}'s landing ran only its own scope's check"
        );
    }
    assert_eq!(
        kept.note_of(chunks, "changed files outside the scope chunks: notes.txt"),
        1,
        "the stray note was handed back with the refusal's words\n{}",
        kept.outputs()
    );
    assert_eq!(kept.unit(chunks)["attempt"], 2);

    for scope in ["slugify", "clamp", "chunks"] {
        until(&kept, &format!("{scope}'s lander ends"), || {
            let jobs = kept.scope_lander_jobs(scope);
            !jobs.is_empty() && jobs.iter().all(|(_, ending)| !ending.is_null())
        });
        let jobs = kept.scope_lander_jobs(scope);
        assert!(
            !jobs.is_empty(),
            "the keeper started {scope}'s lander\n{}",
            kept.outputs()
        );
        for (state, ending) in &jobs {
            assert_eq!(
                (state.as_str(), &ending["how"], &ending["code"]),
                ("exited", &Value::from("exited"), &Value::from(0)),
                "{scope}'s lander exited on its own once its scope was empty: {ending}"
            );
        }
    }
    assert!(kept.scope_lander_jobs("is_palindrome").is_empty());
    let status = kept.status();
    assert_eq!(status["lander"]["running"], true, "{status}");
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

fn waits_with_claims_held(kept: &Kept) -> std::process::Child {
    let waiting = kept
        .toy(&["--json", "up", "--when-quiet", "10m", "--hold-claims"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    until(kept, "status says that claims are held", || {
        kept.status()["claims_held"]["until"].is_string()
    });
    waiting
}

fn a_session_the_next_build_hands_back(functions: &[&str], lanes: &str) -> (Kept, Value) {
    let kept = Kept::installed(functions);
    if functions.len() > 1 {
        kept.json(&["tracker", "park", "2"]);
    }
    let first = kept.json(&["up", "--lanes", lanes]);
    until(&kept, "the session starts", || kept.started(functions[0]));
    until(&kept, "the keeper names its wf build on the run", || {
        kept.run_build() == first["build"]
    });
    kept.install(b"another build");
    kept.journal(
        "UPDATE effect SET input = json_set(input, '$.time_limit', 'PT1M') WHERE unit = 1 AND kind = 'session'",
    );
    (kept, first)
}

#[test]
fn up_holding_claims_moves_a_busy_run_once_its_session_is_through_and_the_new_build_works_the_rest()
{
    let (kept, first) = a_session_the_next_build_hands_back(&["slugify", "clamp"], "2");
    let waiting = waits_with_claims_held(&kept);
    kept.json(&["tracker", "unpark", "2"]);
    kept.release_only("slugify");
    until(
        &kept,
        "the session in flight lands on the old build",
        || kept.unit(1)["state"] == "done",
    );
    let ended = waiting.wait_with_output().unwrap();
    assert!(ended.status.success(), "{ended:?}\n{}", kept.outputs());
    let moved: Value = serde_json::from_slice(&ended.stdout).unwrap();
    assert_eq!(moved["moves"], true, "{moved}");
    assert_ne!(moved["build"], first["build"]);
    kept.release();
    until(&kept, "the queued unit lands", || {
        kept.unit(2)["state"] == "done"
    });
    let steps_of_another_build = |steps: &str, build: &Value| {
        kept.sql(&format!(
            "SELECT count(*) FROM effect WHERE {steps} AND build IS NOT '{}'",
            build.as_str().unwrap()
        ))
    };
    let until_its_session_is_through =
        "unit = 1 AND seq <= (SELECT max(seq) FROM effect WHERE unit = 1 AND kind = 'session')";
    assert_eq!(
        steps_of_another_build(until_its_session_is_through, &first["build"]),
        0,
        "the old build works unit 1 until its session is through; either build may land it"
    );
    assert_eq!(steps_of_another_build("unit = 2", &moved["build"]), 0);
    assert_eq!(kept.sql("SELECT count(*) FROM attempt_not_counted"), 0);
    assert!(kept.status()["claims_held"].is_null());
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "how soon lanes claim again is measured on the clock"
)]
fn killing_an_up_that_holds_claims_lets_the_old_lanes_claim_again_within_a_minute() {
    let (kept, first) = a_session_the_next_build_hands_back(&["slugify", "clamp"], "2");
    let mut waiting = waits_with_claims_held(&kept);
    kept.json(&["tracker", "unpark", "2"]);
    until(&kept, "the free lane finds claims held", || {
        kept.lane("lane-2")["idle"]
            .as_str()
            .is_some_and(|why| why.starts_with("new claims are held until"))
    });
    std::thread::sleep(Duration::from_secs(8));
    assert_eq!(kept.unit(2)["state"], "queued", "{}", kept.outputs());
    waiting.kill().unwrap();
    waiting.wait().unwrap();
    let killed = Instant::now();
    until(&kept, "a lane claims the queued unit", || {
        kept.started("clamp")
    });
    assert!(killed.elapsed() < Duration::from_secs(60));
    assert_eq!(kept.run_build(), first["build"]);
    assert!(kept.status()["claims_held"].is_null());
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

#[test]
fn a_lane_for_one_goal_takes_only_its_label_outlives_a_kill_and_a_move_and_leaves_the_rest_to_others()
 {
    let kept = Kept::installed(&["slugify", "clamp", "chunks"]);
    let (name, code) = SCOPED_RIGHT[0];
    std::fs::write(kept.root.join("impls").join(format!("{name}.py")), code).unwrap();
    let [other, unlabelled, labelled] = ["slugify", "clamp", "chunks"].map(|f| kept.id_of(f));
    let label = |unit: i64| {
        kept.json(&["tracker", "label", &unit.to_string(), "+slow"]);
    };
    kept.json(&["up", "--lanes", "1"]);
    until(&kept, "lane-1 works a unit of its own", || {
        kept.lane("lane-1")["unit"] == other && kept.started("slugify")
    });
    label(labelled);
    let goal_lane = |words: &[&str], why: &str| {
        let mut said = vec!["goal-lane"];
        said.extend(words);
        said.extend(["--by", "overseer-1", "--note", why]);
        kept.json(&said)
    };
    goal_lane(
        &[
            "start",
            "trim-tests",
            "--label",
            "slow",
            "--goal",
            "under 1475",
        ],
        "every landing waits on the tests",
    );
    until(&kept, "the goal lane works the labelled unit", || {
        kept.goal_lane()["unit"] == labelled && kept.started("chunks")
    });
    assert_eq!(
        kept.unit(unlabelled)["state"],
        "queued",
        "the unit without the label, first in the queue, is left"
    );
    label(unlabelled);
    let first = kept.goal_lane();
    kill(&kept, &job_of(&first));
    let started_again = |before: &Value| {
        let line = kept.goal_lane();
        running(&line) && job_of(&line) != job_of(before)
    };
    until(&kept, "the killed goal lane is started again", || {
        started_again(&first)
    });
    let second = kept.goal_lane();
    kept.install(b"another build");
    let moved = kept.json(&["up"]);
    assert_eq!(moved["moves"], true, "{moved}");
    until(
        &kept,
        "the goal lane is started again after the move",
        || started_again(&second),
    );
    let build = moved["build"].as_str().unwrap();
    let job = job_of(&kept.goal_lane());
    assert_eq!(
        kept.sql(&format!(
            "SELECT count(*) FROM job WHERE name = '{job}' AND spec LIKE '%/run/{build}/%'"
        )),
        1,
        "it runs the program the run moved to"
    );
    goal_lane(
        &["goal", "trim-tests", "no test over 10 seconds"],
        "three tests are half the time",
    );
    let held = kept.goal_lane();
    assert_eq!(held["goal"]["text"], "no test over 10 seconds", "{held}");
    goal_lane(&["end", "trim-tests"], "the goal is met");
    kept.release_only("chunks");
    until(&kept, "the goal lane is gone with its unit through", || {
        kept.goal_lane().is_null() && kept.unit(labelled)["state"] == "done"
    });
    assert_eq!(kept.unit(labelled)["attempt"], 1);
    assert_eq!(
        kept.sql(&format!(
            "SELECT count(*) FROM effect WHERE unit = {labelled} AND kind = 'session'"
        )),
        1,
        "one session did the unit through the kill, the move and the new goal"
    );
    assert_eq!(kept.unit(unlabelled)["state"], "queued");
    kept.release();
    until(
        &kept,
        "another lane lands the unit left under the label",
        || kept.unit(unlabelled)["state"] == "done",
    );
    assert_eq!(
        kept.sql(&format!(
            "SELECT count(*) FROM transition WHERE machine = 'unit' AND subject = {unlabelled} AND event = 'claim' AND actor = 'lane-1'"
        )),
        1
    );
    assert_eq!(
        kept.sql("SELECT count(*) FROM transition WHERE machine = 'goal_lane' AND json_extract(detail, '$.goal') IN ('under 1475', 'no test over 10 seconds') AND note != ''"),
        2,
        "both goals are kept with their reasons"
    );
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}

#[test]
fn a_timer_runs_planned_commands_with_the_variables_of_the_shell_that_planned_them_and_keeps_what_a_failing_one_said()
 {
    let kept = Kept::new(&["slugify"]);
    let planned = |id: i64| {
        let listed = kept.json(&["at", "list"]);
        let found = listed.as_array().unwrap().iter().find(|it| it["id"] == id);
        found.cloned().unwrap()
    };
    let later = kept.json(&["at", "8h", "--", "up", "--lanes", "4"]);
    assert_eq!(later["state"], "planned", "{later}");
    let tail = kept.store_tail();
    assert!(planned_files(&tail, 1).iter().all(|file| file.exists()));
    kept.json(&["at", "cancel", "1", "--note", "not tonight"]);
    assert_eq!(planned(1)["state"], "cancelled");

    kept.json(&["at", "2s", "--", "resize", "99", "1", "2"]);
    kept.json(&[
        "at",
        "2s",
        "--by",
        "overseer-1",
        "--note",
        "quiet",
        "--",
        "up",
        "--lanes",
        "1",
    ]);
    until(&kept, "both planned commands end", || {
        [2, 3].iter().all(|id| !planned(*id)["ended_at"].is_null())
    });
    let failed = planned(2);
    assert_eq!(failed["state"], "failed", "{failed}");
    let said = std::fs::read_to_string(failed["output"].as_str().unwrap()).unwrap();
    assert!(said.contains("error: "), "{said}");
    let opened = planned(3);
    let said = std::fs::read_to_string(opened["output"].as_str().unwrap()).unwrap();
    assert_eq!(opened["state"], "done", "{opened}: {said}");
    until(&kept, "the timers are removed", || {
        (1..=3).all(|id| planned_files(&tail, id).iter().all(|file| !file.exists()))
    });

    until(
        &kept,
        "a lane starts the worker TOY_WORKER named in the planning shell",
        || kept.started("slugify"),
    );
    kept.release();
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}
