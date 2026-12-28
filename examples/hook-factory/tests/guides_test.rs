#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world};

const EDITS_AND_ASKS_THE_HOOK: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, subprocess

seen = pathlib.Path(__file__).with_name("seen")
seen.mkdir(exist_ok=True)
files = sorted(str(p) for p in pathlib.Path(".").rglob("*") if ".git" not in p.parts)
history = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True).returncode == 0
(seen / str(os.getpid())).write_text(json.dumps({
    "files": files,
    "history": history,
    "folder": os.getcwd(),
    "state": os.environ["WF_STATE_DIR"],
    "prompt": pathlib.Path(os.environ["WF_PROMPT_FILE"]).read_text(),
}))

def edits(path, text):
    file = pathlib.Path(path)
    file.write_text(text)
    settings = json.loads(pathlib.Path(".claude/settings.json").read_text())
    told = ""
    for group in settings["hooks"]["PostToolUse"]:
        for hook in group["hooks"]:
            told += subprocess.run(hook["command"], shell=True, text=True, capture_output=True, input=json.dumps({
                "session_id": "scripted",
                "cwd": os.getcwd(),
                "hook_event_name": "PostToolUse",
                "tool_name": "Edit",
                "tool_input": {"file_path": str(file.resolve())},
                "tool_response": {},
            })).stdout
    return told
"#;
const OBEYS: &str = r#"
if "semicolon" in edits("src/x.txt", "one\n"):
    edits("src/x.txt", "one;\n")
"#;
const ALWAYS_RIGHT: &str = r#"
edits("src/x.txt", "one;\n")
"#;
const NEVER_RIGHT: &str = r#"
edits("src/x.txt", "one\n")
"#;
const EDITS_ELSEWHERE: &str = r#"
edits("other.txt", "one\n")
"#;
const HANGS: &str = r#"
import sys, time
child = subprocess.Popen(["setsid", "sleep", "600"])
pathlib.Path(__file__).with_name("pids").write_text(f"{os.getpid()} {child.pid}")
time.sleep(600)
"#;

struct World {
    dir: tempfile::TempDir,
    services: Option<StandIn>,
}

fn case(more: &str) -> String {
    format!(
        "prompt = \"Add a line to src/x.txt.\"\ncheck = [\"sh\", \"-c\", \"grep -q ';' src/x.txt\"]\n{more}\n"
    )
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn lines(output: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn is_running(pid: &str) -> bool {
    Path::new("/proc").join(pid).exists()
        || Command::new("kill")
            .args(["-0", pid])
            .output()
            .unwrap()
            .status
            .success()
}

impl World {
    fn whose_worker(does: &str) -> World {
        let dir = tempfile::tempdir().unwrap();
        let services = StandIn::install(dir.path().join("services")).unwrap();
        World::with(dir, Some(services), does)
    }

    fn on_real_services_whose_worker(does: &str) -> World {
        World::with(tempfile::tempdir().unwrap(), None, does)
    }

    fn with(dir: tempfile::TempDir, services: Option<StandIn>, does: &str) -> World {
        let world = World { dir, services };
        std::fs::create_dir(world.root()).unwrap();
        os::write_program(world.worker(), format!("{EDITS_AND_ASKS_THE_HOOK}{does}")).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.put(
            "guides/lines.md",
            "+++\ncue = \"When you write a line.\"\npaths = [\"src/**\"]\nfrom = \"docs/lines.md#endings\"\n+++\n",
        );
        world.put(
            "docs/lines.md",
            "# Lines\n\n## Endings\n\nEnd every line with a semicolon.\n",
        );
        world.put(
            "guides/another.md",
            "+++\ncue = \"When you write.\"\npaths = [\"**\"]\n+++\nWrite in blue.\n",
        );
        world.put("guides/lines/adds/case.toml", &case(""));
        world.put("guides/lines/adds/files/src/x.txt", "");
        world.put("guides/lines/adds/files/README.txt", "A small tree.\n");
        world.put(".gitignore", "state/\n");
        world.put("guides/lines/adds/files/state/wf.db", "ignored");
        world.put("elsewhere.txt", "not part of the case");
        world.git(&["add", "-A"]);
        world.git(&["commit", "-q", "-m", "a history"]);
        world
    }

    fn base(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn root(&self) -> PathBuf {
        self.base().join("repo")
    }

    fn worker(&self) -> PathBuf {
        self.base().join("worker/worker")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.root().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ran = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(self.root())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn ran(&self, args: &[&str]) -> Output {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        if let Some(services) = &self.services {
            let path = std::env::var_os("PATH").unwrap();
            let folders =
                std::iter::once(services.dir().to_path_buf()).chain(std::env::split_paths(&path));
            command
                .env("PATH", std::env::join_paths(folders).unwrap())
                .env(RUNTIME_DIR_ENV, services.runtime_dir());
        }
        command
            .args(args)
            .current_dir(self.root())
            .env("HOME", self.base())
            .env("WF_STATE_DIR", self.base().join("state"))
            .env("HOOK_GUIDES", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env("HOOK_WORKER", self.worker())
            .output()
            .unwrap()
    }

    fn tested(&self, runs: &str) -> Output {
        self.ran(&["guides", "test", "lines", "--runs", runs, "--yes"])
    }

    fn sessions(&self) -> Vec<Value> {
        let Ok(seen) = self.worker().with_file_name("seen").read_dir() else {
            return Vec::new();
        };
        seen.map(|file| {
            serde_json::from_str(&std::fs::read_to_string(file.unwrap().path()).unwrap()).unwrap()
        })
        .collect()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if std::thread::panicking()
            && let Ok(pids) = std::fs::read_to_string(self.worker().with_file_name("pids"))
        {
            let _ = Command::new("kill")
                .arg("-9")
                .args(pids.split(' '))
                .output();
        }
    }
}

#[test]
fn a_worker_that_obeys_the_guide_only_when_given_it_passes_3_of_3_against_0_of_3() {
    let world = World::whose_worker(OBEYS);
    let tested = world.ran(&["guides", "test", "lines", "--yes"]);
    let said = text(&tested);
    assert!(tested.status.success(), "{said}");
    assert!(
        said.contains("adds: 3 of 3 with the guide against 0 of 3 without it: sessions with the guide did better"),
        "{said}"
    );
    assert_eq!(world.sessions().len(), 6);
}

#[test]
fn both_guide_trials_run_gh_with_only_the_session_sign_in() {
    let world = World::whose_worker(&format!(
        r#"
assert not os.environ.get("GH_TOKEN") and not os.environ.get("GH_ENTERPRISE_TOKEN")
subprocess.run(["gh", "api", "user"], check=True)
{OBEYS}"#
    ));
    let config = world.base().join(".config/wf");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("github.toml"),
        "[hook-factory]\nfactory = [\"echo\", \"synthetic-writer\"]\nsession = [\"echo\", \"synthetic-reader\"]\n",
    )
    .unwrap();
    os::write_program(
        world.services.as_ref().unwrap().dir().join("gh"),
        "#!/bin/sh\ntest \"$GH_TOKEN\" = synthetic-reader && test \"$GH_ENTERPRISE_TOKEN\" = synthetic-reader\n",
    )
    .unwrap();
    let tested = world.tested("1");
    assert!(
        tested.status.success(),
        "give both trials the session PATH so only gh gets the reader token: {}",
        text(&tested)
    );
}

#[test]
fn a_worker_that_always_succeeds_shows_that_the_case_proves_nothing() {
    let world = World::whose_worker(ALWAYS_RIGHT);
    let tested = world.tested("2");
    let said = text(&tested);
    assert!(!tested.status.success(), "{said}");
    assert!(
        said.contains("2 of 2 with the guide against 2 of 2 without it: the case proves nothing"),
        "{said}"
    );
}

#[test]
fn a_guide_that_changes_nothing_ends_non_zero() {
    let world = World::whose_worker(NEVER_RIGHT);
    let tested = world.tested("1");
    let said = text(&tested);
    assert!(!tested.status.success(), "{said}");
    assert!(
        said.contains(
            "0 of 1 with the guide against 0 of 1 without it: sessions with the guide did no better"
        ),
        "{said}"
    );
}

#[test]
fn a_run_whose_session_never_got_the_guide_has_no_verdict() {
    let world = World::whose_worker(EDITS_ELSEWHERE);
    let tested = world.ran(&["guides", "test", "lines", "--runs", "1", "--yes", "--json"]);
    assert!(!tested.status.success(), "{tested:?}");
    let lines = lines(&tested);
    let runs: Vec<_> = lines
        .iter()
        .filter(|line| line["run"].is_number())
        .map(|line| (&line["with_guide"], &line["verdict"], &line["why"]))
        .collect();
    let never = json!("the guide never reached the session");
    assert_eq!(runs[0], (&json!(true), &json!("no_verdict"), &never));
    assert_eq!((runs[1].0, runs[1].1), (&json!(false), &json!("fail")));
    assert_eq!(
        lines.last().unwrap()["cases"][0]["shows"],
        json!("unknown"),
        "{lines:?}"
    );
}

#[test]
fn a_copy_holds_the_case_and_at_most_its_guide() {
    let world = World::whose_worker(OBEYS);
    let tested = world.tested("1");
    assert!(tested.status.success(), "{}", text(&tested));
    let small_tree = [
        ".claude",
        ".claude/settings.json",
        "README.txt",
        "src",
        "src/x.txt",
    ];
    let with_the_guide = [
        ".claude",
        ".claude/settings.json",
        "README.txt",
        "docs",
        "docs/lines.md",
        "guides",
        "guides/lines.md",
        "src",
        "src/x.txt",
    ];
    let mut sessions = world.sessions();
    sessions.sort_by_key(|seen| seen["files"].as_array().unwrap().len());
    let [without, with] = sessions.as_slice() else {
        panic!("{sessions:?}")
    };
    assert_eq!(without["files"], json!(small_tree));
    assert_eq!(with["files"], json!(with_the_guide));
    for seen in [without, with] {
        assert_eq!(seen["history"], json!(false));
        assert_eq!(seen["prompt"], json!("Add a line to src/x.txt."));
        let folder = Path::new(seen["folder"].as_str().unwrap());
        let state = Path::new(seen["state"].as_str().unwrap());
        assert!(!folder.starts_with(world.root()), "{seen}");
        assert!(!state.starts_with(folder), "{seen}");
        assert_ne!(state, world.base().join("state"));
        assert!(!folder.exists() && !state.exists(), "{seen}");
    }
}

#[test]
fn the_check_finds_its_case_and_no_trace_of_the_guide() {
    let world = World::whose_worker(OBEYS);
    world.put(
        "guides/lines/adds/case.toml",
        "prompt = \"Add a line.\"\ncheck = [\"sh\", \"-c\", \". \\\"$GUIDE_CASE/judge.sh\\\"\"]\n",
    );
    world.put(
        "guides/lines/adds/judge.sh",
        "if [ -e guides ] || [ -e docs/lines.md ]; then exit 75; fi\ngrep -q ';' src/x.txt\n",
    );
    let tested = world.tested("1");
    assert!(tested.status.success(), "{}", text(&tested));
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "needs setsid, which macOS lacks")]
fn a_worker_that_hangs_ends_at_the_limit_and_leaves_no_process() {
    let world = World::on_real_services_whose_worker(HANGS);
    world.put("guides/lines/adds/case.toml", &case("time_limit = \"3s\""));
    let tested = world.tested("1");
    let said = text(&tested);
    assert!(!tested.status.success(), "{said}");
    assert!(
        said.contains("0 of 1 (1 with no verdict) with the guide against 0 of 1 (1 with no verdict) without it"),
        "{said}"
    );
    assert_eq!(said.matches("its limit of 3s").count(), 2, "{said}");
    let pids = std::fs::read_to_string(world.worker().with_file_name("pids")).unwrap();
    for pid in pids.split(' ') {
        assert!(!is_running(pid), "{pid} of {pids} still runs: {said}");
    }
}

#[test]
fn a_control_must_pass_both_ways() {
    let world = World::whose_worker(OBEYS);
    let control = |check: &str| {
        format!("prompt = \"Add a line.\"\ncheck = [\"sh\", \"-c\", \"{check}\"]\ncontrol = true\n")
    };
    world.put(
        "guides/lines/keeps/case.toml",
        &control("grep -q one src/x.txt"),
    );
    world.put("guides/lines/keeps/files/src/x.txt", "");
    let tested = world.tested("1");
    let said = text(&tested);
    assert!(tested.status.success(), "{said}");
    assert!(
        said.contains(
            "keeps: 1 of 1 with the guide against 1 of 1 without it: the control passes both ways"
        ),
        "{said}"
    );

    world.put(
        "guides/lines/keeps/case.toml",
        &control("! grep -q ';' src/x.txt"),
    );
    let tested = world.tested("1");
    let said = text(&tested);
    assert!(!tested.status.success(), "{said}");
    assert!(
        said.contains("keeps: 0 of 1 with the guide against 1 of 1 without it: the control must pass both ways"),
        "{said}"
    );
}

#[test]
fn without_yes_it_says_how_many_sessions_it_would_start_and_starts_none() {
    let world = World::whose_worker(OBEYS);
    let asked = world.ran(&["guides", "test", "lines"]);
    let said = text(&asked);
    assert!(!asked.status.success(), "{said}");
    assert!(
        said.contains("6 sessions: 1 case of lines, 3 with the guide and 3 without it for each"),
        "{said}"
    );
    assert!(said.contains("None was started: pass --yes"), "{said}");
    assert!(world.sessions().is_empty());
}

#[test]
fn a_case_that_could_mislead_is_refused_before_any_session() {
    for (file, text_of_it, says) in [
        (
            "guides/lines/adds/case.toml",
            case("control = true"),
            "has no case that could show it helps",
        ),
        (
            "guides/lines/adds/files/guides/extra.md",
            String::from("Extra."),
            "is a guide",
        ),
        (
            "guides/lines/adds/case.toml",
            case("limit = \"3s\""),
            "unknown field `limit`",
        ),
        (
            "guides/lines/adds/case.toml",
            String::from("prompt = \"Do it.\"\ncheck = []\n"),
            "its check is empty",
        ),
        (
            "guides/lines/adds/case.toml",
            case("time_limit = \"0s\""),
            "its time_limit is not positive",
        ),
        (
            "guides/lines.md",
            String::from("End every line."),
            "the guide lines is not whole: guides/lines.md: ",
        ),
    ] {
        let world = World::whose_worker(OBEYS);
        world.put(file, &text_of_it);
        let tested = world.tested("1");
        let said = text(&tested);
        assert!(!tested.status.success(), "{said}");
        assert!(said.contains(says), "{says}: {said}");
        assert!(world.sessions().is_empty(), "{said}");
    }

    for leads_to in ["elsewhere.txt", "docs"] {
        let world = World::whose_worker(OBEYS);
        let link = world.root().join("guides/lines/adds/files/away");
        std::os::unix::fs::symlink(world.root().join(leads_to), link).unwrap();
        let said = text(&world.tested("1"));
        assert!(said.contains("symbolic link"), "{leads_to}: {said}");
        assert!(world.sessions().is_empty(), "{leads_to}: {said}");
    }
}
