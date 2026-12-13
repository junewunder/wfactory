#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;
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

struct Kept {
    _services: Option<OwnedServices>,
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    exe: PathBuf,
}

fn runtime_service_dir() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").expect("a systemd user session");
    PathBuf::from(runtime).join("systemd").join("user")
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
        std::fs::write(
            &worker,
            format!(
                r#"#!/bin/bash
set -eu
name=$(grep -o 'Implement the function `[a-z_]*`' "$WF_PROMPT_FILE" | head -1 | cut -d'`' -f2)
touch "{root}/started-$name"
while [ -e "{root}/hold" ]; do sleep 0.2; done
cp "{impls}/$name.py" "src/toy/$name.py"
eval "$WF_SUBMIT --outcome done --report 'wrote $name'"
"#,
                root = root.display(),
                impls = impls.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(root.join("hold"), "").unwrap();
        let mut kept = Kept {
            _services: None,
            _dir: dir,
            root,
            repo: seeded.repo,
            exe: PathBuf::from(env!("CARGO_BIN_EXE_toy")),
        };
        kept.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
        let tail = kept.store_tail();
        let keeper = format!("wf-keeper-{tail}");
        let service_dir = runtime_service_dir();
        kept._services = Some(own_services(
            &[format!("{keeper}.service"), format!("wf-{tail}-*")],
            &[
                service_dir.join(format!("{keeper}.service")),
                service_dir
                    .join("default.target.wants")
                    .join(format!("{keeper}.service")),
            ],
        ));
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
        std::fs::write(&partial, image).unwrap();
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755)).unwrap();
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
        let mut command = Command::new(&self.exe);
        command
            .args(args)
            .current_dir(&self.repo)
            .env_remove("WF_STATE_DIR")
            .env("WF_SERVICE_DIR", runtime_service_dir())
            .env("WF_USAGE_FILE", self.root.join("usage.json"))
            .env("TOY_WORKER", self.root.join("worker.sh"));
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

fn kill(job: &str) {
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
    kill(&job_of(&first));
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
        kill(&job);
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
fn up_from_a_newly_installed_build_moves_a_lane_and_its_session_runs_on_as_the_same_job() {
    let kept = Kept::installed(&["slugify"]);
    let first = kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the session starts", || kept.started("slugify"));
    until(&kept, "the keeper names its build on the run", || {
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
        human.starts_with("the installed build ") && human.contains("up moves them onto it"),
        "{human}"
    );
    let moved = kept.json(&["up", "--lanes", "1"]);
    assert_eq!(
        (&moved["moves"], &moved["installed"], &moved["build"]),
        (&true.into(), &"unchanged".into(), &apart["installed"]),
        "{moved}"
    );
    until(
        &kept,
        "the keeper moves the run onto the installed build",
        || kept.run_build() == apart["installed"],
    );
    until(
        &kept,
        "lane-1 is started again from the installed build",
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
    kept.release();
    until(&kept, "the unit lands", || kept.unit(1)["state"] == "done");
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

#[test]
fn a_lane_that_dies_after_an_install_ends_its_keeper_and_the_keeper_after_it_moves_the_fleet() {
    let kept = Kept::installed(&["slugify"]);
    let first = kept.json(&["up", "--lanes", "1"]);
    until(&kept, "the session starts", || kept.started("slugify"));
    until(&kept, "the keeper names its build on the run", || {
        kept.run_build() == first["build"]
    });
    let held = kept.lane("lane-1");
    kept.install(b"another build");
    let installed = kept.status()["on_another_build"]["installed"].clone();
    assert!(installed.is_string());
    kill(&job_of(&held));
    until(&kept, "the keeper after it moves the run", || {
        kept.run_build() == installed
    });
    let said = std::fs::read_to_string(kept.repo.join(".wf").join("keeper.out")).unwrap();
    assert!(
        said.contains("keeper.another_build_installed") && said.contains("AnotherBuildInstalled"),
        "{said}"
    );
    until(&kept, "lane-1 runs again", || {
        let line = kept.lane("lane-1");
        running(&line) && job_of(&line) != job_of(&held)
    });
    assert_eq!(
        kept.sql("SELECT count(*) FROM job WHERE tag LIKE 'run%.m1.n%'"),
        2,
        "the keeper on the old build started nothing"
    );
    kept.release();
    until(&kept, "the unit lands", || kept.unit(1)["state"] == "done");
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
}
