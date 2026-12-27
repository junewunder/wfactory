#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use test_services::command_in_world;

#[test]
fn job_room_and_status_show_free_disk_on_the_state_directory_filesystem() {
    let toy = Toy::with_an_empty_state(&RIGHT);
    for command in [&["job", "room"][..], &["status"]] {
        let human = String::from_utf8(toy.toy(command).output().unwrap().stdout).unwrap();
        assert!(
            human.contains("disk at the state directory") && human.contains(" free of "),
            "{human}"
        );
        let shown = toy.json(command);
        let disk = &shown["disk"];
        let total = disk["total"].as_u64().unwrap();
        assert!(
            total > 0 && disk["free"].as_u64().unwrap() <= total,
            "{shown}"
        );
    }
}

#[test]
fn status_of_a_state_with_no_units_prints_nothing_on_stderr_and_logs_what_it_observed() {
    let toy = Toy::with_an_empty_state(&RIGHT);
    let quiet = toy.toy(&["status"]).output().unwrap();
    assert!(quiet.status.success(), "{quiet:?}");
    assert_eq!(String::from_utf8(quiet.stderr).unwrap(), "");
    assert_eq!(toy.logged("status.observed").len(), 1);
    let shown = toy.toy(&["-v", "status"]).output().unwrap();
    let said = String::from_utf8(shown.stderr).unwrap();
    assert!(said.contains("status.observed"), "{said}");
}

#[test]
fn status_shows_the_disk_the_factory_keeps_only_as_last_measured_even_while_a_cache_key_is_held() {
    let toy = Toy::new(&RIGHT);
    let state = toy.repo.join(".wf");
    let unit = &toy.units()[0];
    let id = unit["id"].as_i64().unwrap();
    let title = unit["title"].as_str().unwrap();
    let tree = format!("work/unit-{id}-a1");
    std::fs::create_dir_all(state.join(&tree)).unwrap();
    std::fs::write(state.join(&tree).join("build"), vec![1; 3 << 20]).unwrap();
    assert_eq!(
        toy.json(&["status"])["disk_usage"],
        serde_json::json!({"reading": "not_measured"})
    );

    let mut cache = wf::Cache::open(&state).unwrap();
    let key = cache
        .key("summary")
        .unwrap()
        .value("input", "a")
        .build()
        .unwrap();
    let wf::Entry::Miss(writer) = cache.entry(&key).unwrap() else {
        panic!("a cold key is a miss");
    };
    let scratch = writer.scratch_dir().unwrap();
    std::fs::write(scratch.join("summary"), vec![3; 2 << 20]).unwrap();
    let held = toy.json(&["status", "--disk"])["disk_usage"].take();
    assert_eq!(held["reading"], "measured");
    let largest = &held["work_trees"]["largest"][0];
    assert_eq!(
        (&largest["unit"], &largest["name"], &largest["path"]),
        (&Value::from(id), &Value::from(title), &Value::from(tree))
    );
    assert!(largest["bytes"].as_u64().unwrap() >= 3 << 20, "{held}");
    assert_eq!(held["cache_entries"]["count"], 0);
    assert_eq!(held["unfinished_cache_entries"]["count"], 1);
    writer.commit(&scratch).unwrap();

    let mut last = toy.json(&["status"])["disk_usage"].take();
    last["age_seconds"] = held["age_seconds"].clone();
    assert_eq!(last, held);
    let human = String::from_utf8(toy.toy(&["status", "--disk"]).output().unwrap().stdout).unwrap();
    for words in [title, "units' work trees", "cache entries", "job output"] {
        assert!(human.contains(words), "{human}");
    }
    let done = toy.json(&["status"])["disk_usage"].take();
    let entry = &done["cache_entries"]["largest"][0];
    assert_eq!(entry["name"], "summary");
    assert!(entry["bytes"].as_u64().unwrap() >= 2 << 20, "{done}");
}

#[test]
fn a_run_command_by_another_name_without_a_reason_is_refused_and_leaves_no_state() {
    let toy = Toy::unfiled(&RIGHT);
    for words in [
        &["up", "--lanes", "1"][..],
        &["resize", "1", "1", "2"],
        &["down"],
    ] {
        let state = tempfile::tempdir().unwrap();
        let output = toy
            .toy(&[&["--by", "overseer-2"], words].concat())
            .env("WF_STATE_DIR", state.path())
            .output()
            .unwrap();
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(
            !output.status.success() && said.contains("--note"),
            "{said}"
        );
        assert!(!state.path().join("state.db").exists(), "{words:?}");
    }
}

fn a_path_with_only(toy: &Toy, programs: &[&str]) -> PathBuf {
    let bin = toy.root.join("only-these");
    std::fs::create_dir(&bin).unwrap();
    for program in programs {
        let found = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join(program))
            .find(|path| path.exists())
            .unwrap();
        std::os::unix::fs::symlink(found, bin.join(program)).unwrap();
    }
    bin
}

#[test]
fn without_a_service_manager_up_lane_lander_and_job_start_say_which_kind_of_none_and_do_nothing() {
    const COMMANDS: [(&[&str], &str); 4] = [
        (&["up", "--lanes", "1"], "up started nothing"),
        (
            &["lane", "--name", "t", "--until-empty"],
            "the lane claimed nothing",
        ),
        (&["lander", "--once"], "the lander landed nothing"),
        (&["job", "start", "--", "true"], "job start started nothing"),
    ];
    const NEEDS_LINUX: &str = "needs Linux with a systemd user session";
    const LINGERING: &str = "loginctl enable-linger";
    let toy = Toy::unfiled(&RIGHT);
    let bin = a_path_with_only(&toy, &["bash", "cp", "env", "git", "python3", "sh"]);
    let config = toy.root.join("config");
    std::fs::create_dir_all(config.join("wf")).unwrap();
    std::fs::write(config.join("wf/machine.toml"), "job_runner = \"systemd\"\n").unwrap();
    let on_that_path = |args: &[&str]| {
        toy.toy(args)
            .env("PATH", &bin)
            .env("XDG_CONFIG_HOME", &config)
            .output()
            .unwrap()
    };
    let all_refuse = |says: &[&str], never: &str| {
        for (args, did_nothing) in COMMANDS {
            let refused = on_that_path(args);
            assert!(!refused.status.success(), "{args:?}: {refused:?}");
            let said = String::from_utf8(refused.stderr).unwrap();
            for part in says.iter().chain([&did_nothing]) {
                assert!(said.contains(part), "{args:?}: {part}: {said}");
            }
            assert!(!said.contains(never), "{args:?}: {said}");
            assert!(
                !said.contains("wf runs its work as systemd"),
                "{args:?}: {said}"
            );
        }
    };
    let state = toy.repo.join(".wf/state.db");

    all_refuse(&[NEEDS_LINUX], "linger");
    assert!(!state.exists(), "a refused command opens no store");

    std::fs::create_dir_all(toy.repo.join("examples/toy")).unwrap();
    std::fs::write(toy.repo.join("examples/toy/Cargo.toml"), "").unwrap();
    for args in [
        &["tracker", "add", "by hand", "--kind", "unit"][..],
        &["status"],
        &["mcp", "--install"],
    ] {
        let ran = on_that_path(args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    os::write_program(
        bin.join("systemctl"),
        "#!/bin/sh\necho 'Failed to connect to user scope bus via local transport' >&2\nexit 1\n",
    )
    .unwrap();
    all_refuse(
        &["Failed to connect to user scope bus", LINGERING],
        NEEDS_LINUX,
    );
    std::fs::remove_file(bin.join("systemctl")).unwrap();
    all_refuse(&[NEEDS_LINUX], "linger");

    let units = toy.units();
    assert_eq!(units.len(), 1, "no scheduled function filed one: {units:?}");
    assert_eq!(
        (&units[0]["state"], &units[0]["attempt"]),
        (&Value::from("queued"), &Value::from(0))
    );
}

fn checked_out_commit() -> String {
    let git = Command::new("git")
        .args(["--git-dir=../../.git", "rev-parse", "HEAD"])
        .output()
        .unwrap();
    if git.status.success() {
        String::from_utf8(git.stdout).unwrap().trim().to_owned()
    } else {
        String::from("unknown")
    }
}

#[test]
fn version_reports_wfactory_even_outside_a_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let output = command_in_world(env!("CARGO_BIN_EXE_toy"), dir.path())
        .current_dir(dir.path())
        .env_remove("WF_STATE_DIR")
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let version = String::from_utf8(output.stdout).unwrap();
    let build = format!(
        "toy wfactory {} {} (store schema {}), change note ",
        env!("CARGO_PKG_VERSION"),
        checked_out_commit(),
        store::SCHEMA_VERSION
    );
    let note = version.strip_prefix(&build).map(str::trim_end);
    assert!(
        note.is_some_and(|note| note.parse::<u32>().is_ok_and(|note| note > 0)),
        "{version}"
    );
}

#[test]
fn up_warns_about_an_older_wf_on_the_path_only_when_it_migrates_the_store() {
    let toy = Toy::unfiled(&RIGHT);
    let wf = toy.root.join("wf");
    let build = os::Build::of_file(Path::new(env!("CARGO_BIN_EXE_toy"))).unwrap();
    let prepare = |response: &str| {
        let state = tempfile::tempdir().unwrap();
        store::create_as_of(
            &state.path().join("state.db"),
            uuid::Uuid::from_u128(1),
            "candidate_broken_base",
        )
        .unwrap();
        let no_copy_fits_so_no_keeper_starts = state.path().join("run").join(build.hex());
        std::fs::create_dir_all(state.path().join("run")).unwrap();
        std::fs::write(no_copy_fits_so_no_keeper_starts, "").unwrap();
        os::write_program(
            &wf,
            format!("#!/bin/sh\n[ \"$1\" = --version ] || exit 1\n{response}\n"),
        )
        .unwrap();
        state
    };
    let up = |state: &tempfile::TempDir| {
        let output = toy
            .toy(&["up", "--lanes", "1"])
            .env("WF_STATE_DIR", state.path())
            .env(
                "PATH",
                format!("{}:{}", toy.root.display(), std::env::var("PATH").unwrap()),
            )
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            !output.status.success() && stderr.contains("File exists"),
            "{stderr}"
        );
        stderr
    };
    let old = prepare("echo 'wf wfactory old (store schema 11)'");
    let first = up(&old);
    assert!(
        first.contains("wf on the PATH understands store schema 11"),
        "{first}"
    );
    let install = store::install_wf(&checked_out_commit());
    assert!(first.lines().any(|line| line == install), "{first}");
    let again = up(&old);
    assert!(!again.contains("wf on the PATH"), "{again}");
    let legacy = up(&prepare(
        "echo \"error: unexpected argument '--version' found\" >&2\nexit 2",
    ));
    assert!(legacy.contains("may not open store schema"), "{legacy}");
    let current = up(&prepare(&format!(
        "echo 'wf wfactory new (store schema {}), change note 7'",
        store::SCHEMA_VERSION
    )));
    assert!(!current.contains("wf on the PATH"), "{current}");
}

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

const WRONG: [(&str, &str); 2] = [
    ("slugify", "def slugify(text):\n    return text\n"),
    ("clamp", "def clamp(value, low, high):\n    return value\n"),
];

struct Toy {
    _dir: tempfile::TempDir,
    root: PathBuf,
    origin: PathBuf,
    repo: PathBuf,
}

impl Toy {
    fn new(first_try: &[(&str, &str)]) -> Toy {
        let toy = Toy::unfiled(first_try);
        toy.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
        toy
    }

    fn with_an_empty_state(first_try: &[(&str, &str)]) -> Toy {
        let toy = Toy::unfiled(first_try);
        let state = toy.repo.join(".wf");
        std::fs::create_dir(&state).unwrap();
        drop(store::Store::open(&state.join("state.db"), uuid::Uuid::now_v7()).unwrap());
        toy
    }

    fn unfiled(first_try: &[(&str, &str)]) -> Toy {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let seeded = toy::seed(&root.join("world"), &["slugify", "clamp"]).unwrap();
        for (round, implementations) in [("first", first_try), ("right", &RIGHT[..])] {
            let at = root.join("impls").join(round);
            std::fs::create_dir_all(&at).unwrap();
            for (name, code) in implementations {
                std::fs::write(at.join(format!("{name}.py")), code).unwrap();
            }
        }
        let worker = root.join("worker.sh");
        os::write_program(
            &worker,
            format!(
                r#"#!/bin/bash
set -eu
if grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then
  if [ -e "{reviewed}" ]; then
    eval "$WF_SUBMIT --outcome pass --report 'it follows the specification'"
  else
    touch "{reviewed}"
    eval "$WF_SUBMIT --outcome fix --finding 'new: clamp returns 0 for clamp(0, 1, 9); it must return 1'"
  fi
  exit 0
fi
if grep -q 'Take a landed change out again' "$WF_PROMPT_FILE"; then
  cp "$WF_PROMPT_FILE" "{undoing}"
  eval "$WF_SUBMIT --outcome done --report 'the revert was all it took'"
  exit 0
fi
check=$(grep -o 'Add the check `[a-z_-]*`' "$WF_PROMPT_FILE" | head -1 | cut -d'`' -f2)
if [ -n "$check" ]; then
  mkdir -p checks
  printf 'exit 0\n' > "checks/$check.sh"
  echo "$check" >> "{added}"
  eval "$WF_SUBMIT --outcome done --report 'added checks/$check.sh'"
  exit 0
fi
name=$(grep -o 'Implement the function `[a-z_]*`' "$WF_PROMPT_FILE" | head -1 | cut -d'`' -f2)
inputs=$(grep -o '`\.wf-gathered/[a-z_.]*`' "$WF_PROMPT_FILE" | head -1 | tr -d '`')
if ! grep -q "class Test" "$inputs"; then
  eval "$WF_SUBMIT --outcome cant --report 'the gathered inputs at $inputs hold no tests'"
  exit 0
fi
round=first
if grep -q 'did not pass\|asks for these fixes' "$WF_PROMPT_FILE"; then round=right; fi
if [ -z "$name" ]; then name=$(grep -o 'Keep working on the function `[a-z_]*`' "$WF_PROMPT_FILE" | head -1 | cut -d'`' -f2); fi
cp "{impls}/$round/$name.py" "src/toy/$name.py"
if [ "$round" = first ] && [ -e "{stray}" ]; then echo 'a note to self' > notes.txt; fi
if [ "$round" = right ]; then rm -f notes.txt; fi
eval "$WF_SUBMIT --outcome done --report 'wrote $name from $round'"
"#,
                impls = root.join("impls").display(),
                stray = root.join("stray").display(),
                reviewed = root.join("reviewed").display(),
                added = root.join("added").display(),
                undoing = root.join("undoing").display(),
            ),
        )
        .unwrap();
        Toy {
            _dir: dir,
            root,
            origin: seeded.origin,
            repo: seeded.repo,
        }
    }

    fn toy(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_toy"), &self.root);
        command
            .args(args)
            .current_dir(&self.repo)
            .env_remove("WF_STATE_DIR")
            .env("WF_USAGE_FILE", self.root.join("usage.json"))
            .env("WF_GITHUB_FILE", self.root.join("github.json"))
            .env_remove("TOY_CODEX_MODEL")
            .env_remove("TOY_FIX_WITH")
            .env(toy::POLL_MS_ENV, "100")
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

    fn lane(&self) -> Output {
        self.run_until_empty(&["lane", "--name", "t", "--until-empty"])
    }

    fn lander(&self) -> Output {
        self.run_until_empty(&["lander", "--until-empty"])
    }

    fn run_until_empty(&self, args: &[&str]) -> Output {
        let output = command_in_world("timeout", &self.root)
            .args(["--kill-after=10", "240", env!("CARGO_BIN_EXE_toy")])
            .args(args)
            .current_dir(&self.repo)
            .env_remove("WF_STATE_DIR")
            .env("WF_USAGE_FILE", self.root.join("usage.json"))
            .env("WF_GITHUB_FILE", self.root.join("github.json"))
            .env_remove("TOY_CODEX_MODEL")
            .env_remove("TOY_FIX_WITH")
            .env(toy::POLL_MS_ENV, "100")
            .env("TOY_WORKER", self.root.join("worker.sh"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "toy {args:?} failed or ran past four minutes: {output:?}"
        );
        output
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        self.json(&["log", "--name", name, "--limit", "500"])
            .as_array()
            .unwrap()
            .clone()
    }

    fn units(&self) -> Vec<Value> {
        self.json(&["tracker", "list"]).as_array().unwrap().clone()
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn services_left(toy: &Toy) -> Vec<String> {
    toy.json(&["job", "list"])
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|job| {
            let service = format!("{}.service", job["name"].as_str().unwrap());
            let listed = Command::new("systemctl")
                .args(["--user", "list-units", "--all", "--no-legend", &service])
                .output()
                .unwrap();
            let listed = String::from_utf8(listed.stdout).unwrap();
            (!listed.trim().is_empty()).then_some(service)
        })
        .collect()
}

#[test]
fn a_lane_and_a_lander_warn_and_keep_working_when_the_login_manager_refuses_sleep_protection() {
    let toy = Toy::unfiled(&RIGHT);
    os::write_program(
        toy.root.join("systemctl"),
        "#!/bin/sh\ncase \"$*\" in *Version) echo Version=259;; *) echo enabled;; esac\n",
    )
    .unwrap();
    let inhibit = toy.root.join("systemd-inhibit");
    os::write_program(
        &inhibit,
        "#!/bin/sh\necho 'Failed to inhibit: Access denied, requires interactive authentication' >&2\nexit 1\n",
    )
    .unwrap();
    let path = std::env::join_paths(
        std::iter::once(toy.root.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    for args in [
        &["lane", "--name", "t", "--once", "--only", "unused"][..],
        &["lander", "--once"],
    ] {
        let output = toy.toy(args).env("PATH", &path).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(
            said.contains("awake.not_held")
                && said.contains("login manager refused")
                && said.contains("interactive authentication")
                && said.contains("desktop")
                && said.contains("machine may sleep"),
            "{args:?} must explain the refusal and how to keep the machine awake: {said}"
        );
    }
}

#[test]
fn a_lanes_scheduled_function_files_both_functions_and_the_lane_lands_them_on_the_remote() {
    let toy = Toy::with_an_empty_state(&RIGHT);
    assert!(toy.units().is_empty());
    let lane = toy.lane();
    let printed = String::from_utf8(lane.stdout).unwrap();
    let units_ran = printed
        .lines()
        .filter(|line| !line.starts_with("scheduled function "))
        .count();
    assert_eq!(units_ran, 2, "{printed}");
    assert!(
        printed.starts_with("scheduled function file-unwritten ran (run 1)\n"),
        "{printed}"
    );
    assert!(
        printed.contains("unit 1 at attempt 1: handed off candidate 1"),
        "{printed}"
    );
    let lander = toy.lander();
    let printed = String::from_utf8(lander.stdout).unwrap();
    assert_eq!(printed.lines().count(), 2, "{printed}");
    assert!(
        printed.contains("unit 1 at attempt 1, candidate 1: landed "),
        "{printed}"
    );
    let units = toy.units();
    for unit in &units {
        assert_eq!(unit["state"], "done", "{unit}");
        assert_eq!(unit["attempt"], 1, "{unit}");
    }
    let fresh = toy.root.join("fresh");
    git(
        &toy.root,
        &["clone", "-q", toy.origin.to_str().unwrap(), "fresh"],
    );
    for (name, code) in RIGHT {
        assert_eq!(
            std::fs::read_to_string(fresh.join("src/toy").join(format!("{name}.py"))).unwrap(),
            code
        );
    }
    let suite = Command::new("python3")
        .args(["-m", "unittest", "discover", "-s", "tests"])
        .current_dir(&fresh)
        .output()
        .unwrap();
    assert!(suite.status.success(), "{suite:?}");
    let ran = String::from_utf8_lossy(&suite.stderr).into_owned();
    assert!(ran.contains("Ran 5 tests"), "{ran}");
    assert!(!ran.contains("skipped"), "{ran}");
    for event in ["run.ended", "session.ended", "check.ended", "land.ended"] {
        let units: Vec<i64> = toy
            .logged(event)
            .iter()
            .map(|logged| logged["fields"]["unit"].as_i64().unwrap())
            .collect();
        assert!(
            units.contains(&1) && units.contains(&2),
            "{event}: {units:?}"
        );
    }
    assert!(services_left(&toy).is_empty(), "{:?}", services_left(&toy));
    toy.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
    let kinds: Vec<(Value, Value)> = toy
        .units()
        .iter()
        .map(|unit| (unit["key"].clone(), unit["kind"].clone()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (Value::from("toy/slugify"), Value::from("unit")),
            (Value::from("toy/clamp"), Value::from("unit")),
            (Value::from(toy::MEASURING_KEY), Value::from(toy::MEASURING)),
        ],
        "a written function is not filed again, and the tip with every function written is measured"
    );
    let listed = toy.json(&["schedule", "list"]);
    assert_eq!(listed[0]["last"]["run"], 2, "{listed}");
    assert_eq!(listed[0]["last"]["holder"], "owner", "{listed}");
    for dir in ["work", "landing"] {
        let trees = toy.repo.join(".wf").join(dir);
        let left: Vec<_> = std::fs::read_dir(&trees)
            .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "{left:?}");
    }
    assert_eq!(git(&toy.repo, &["for-each-ref", "refs/wf/"]), "");
    assert_eq!(
        git(&toy.repo, &["branch", "--list", "wf/*"]),
        "",
        "landed branches are deleted"
    );
}

#[test]
fn a_landed_unit_is_undone_by_a_unit_that_lands_through_the_same_check_and_only_once() {
    let toy = Toy::new(&RIGHT);
    let refused = toy
        .toy(&["tracker", "undo", "1", "--note", "too early"])
        .output()
        .unwrap();
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(
        !refused.status.success() && said.contains("tracker drop 1 --note WHY"),
        "{said}"
    );
    toy.lane();
    toy.lander();
    let undo = ["tracker", "undo", "1", "--note", "it drops accents"];
    let added = toy.json(&undo);
    let id = added["id"].as_i64().unwrap();
    assert_eq!(
        (&added["added"], &added["kind"], &added["conflicts"]),
        (
            &Value::from(true),
            &Value::from(toy::UNDOES),
            &serde_json::json!([])
        ),
        "{added}"
    );
    let shown = toy.json(&["tracker", "show", &id.to_string()]);
    assert_eq!(shown["unit"]["starts_from"], added["revert"], "{shown}");
    assert_eq!(shown["undoes"]["id"], 1, "{shown}");
    assert_eq!(toy.json(&["tracker", "show", "1"])["undone_by"]["id"], id);
    toy.lane();
    toy.lander();
    let done = toy.json(&["tracker", "show", &id.to_string()]);
    assert_eq!(done["unit"]["state"], "done", "{done}");
    let at_tip = |name: &str| {
        let file = format!("main:{}", toy::function_file(name));
        git(&toy.origin, &["show", &file])
    };
    assert!(at_tip("slugify").contains(toy::NOT_WRITTEN));
    assert_eq!(at_tip("clamp"), RIGHT[1].1.trim());
    let prompt = std::fs::read_to_string(toy.root.join("undoing")).unwrap();
    for told in [
        "it drops accents",
        "wrote slugify from first",
        "say it is done",
    ] {
        assert!(prompt.contains(told), "{told} in {prompt}");
    }
    let units = toy.units().len();
    let again = toy.json(&undo);
    assert_eq!(
        (&again["added"], &again["unit"]["id"]),
        (&Value::from(false), &Value::from(id)),
        "{again}"
    );
    assert_eq!(toy.units().len(), units);
}

#[test]
fn the_tip_with_every_function_written_is_measured_once_and_checks_falls_back_to_that_commit() {
    let toy = Toy::unfiled(&RIGHT);
    toy.lane();
    toy.lander();
    toy.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
    let printed = String::from_utf8(toy.lane().stdout).unwrap();
    assert!(
        printed.contains("unit 3 at attempt 1: finished"),
        "{printed}"
    );
    let tip = git(&toy.origin, &["rev-parse", "main"]);
    let at = toy.json(&["checks"]);
    assert_eq!(
        (&at["asked"], &at["commit"]),
        (&Value::from(toy::REMOTE_BRANCH), &Value::from(tip.as_str())),
        "with no --at it reads the branch the factory lands on: {at}"
    );
    let suite = at["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|latest| latest["check"] == toy::SUITE_CHECK)
        .unwrap_or_else(|| panic!("{at}"));
    assert_eq!(
        (
            &suite["verdict"],
            &suite["commit"],
            &suite["commits_back"],
            &suite["unit"]
        ),
        (
            &Value::from("pass"),
            &Value::from(tip.as_str()),
            &Value::from(0),
            &Value::from(3)
        ),
        "{at}"
    );
    toy.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
    assert_eq!(toy.units().len(), 3, "a measured tip is not measured again");
    let elsewhere = toy.root.join("elsewhere");
    git(
        &toy.root,
        &["clone", "-q", toy.origin.to_str().unwrap(), "elsewhere"],
    );
    std::fs::write(elsewhere.join("NOTES"), "later\n").unwrap();
    git(&elsewhere, &["add", "-A"]);
    git(
        &elsewhere,
        &[
            "-c",
            "user.name=elsewhere",
            "-c",
            "user.email=elsewhere@localhost",
            "commit",
            "-q",
            "-m",
            "a later commit",
        ],
    );
    git(&elsewhere, &["push", "-q", "origin", "main"]);
    git(&toy.repo, &["fetch", "-q", "origin"]);
    let human = toy
        .toy(&["checks", "--at", toy::REMOTE_BRANCH])
        .output()
        .unwrap();
    assert!(human.status.success(), "{human:?}");
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(
        human.contains(&format!(
            "suite: pass on {}, 1 commit before, none since (unit 3, attempt 1)",
            &tip[..12]
        )),
        "{human}"
    );
    toy.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
    let units = toy.units();
    assert_eq!(
        units.len(),
        4,
        "the new tip has no verdict, so it is measured"
    );
    assert_eq!(units[3]["kind"], toy::MEASURING);
    assert_eq!(units[3]["state"], "queued");
}

#[test]
fn a_tip_whose_measuring_unit_ended_without_a_verdict_is_not_filed_again() {
    let toy = Toy::unfiled(&RIGHT);
    toy.lane();
    toy.lander();
    toy.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
    let units = toy.units();
    assert_eq!(units.len(), 3, "{units:?}");
    let tip = git(&toy.origin, &["rev-parse", "main"]);
    assert_eq!(
        (&units[2]["kind"], &units[2]["payload"][toy::MEASURING_TIP]),
        (&Value::from(toy::MEASURING), &Value::from(tip.as_str())),
        "the measuring unit names the tip it was filed for"
    );
    toy.json(&["tracker", "drop", "3"]);
    for _ in 0..2 {
        toy.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
    }
    assert_eq!(
        toy.units().len(),
        3,
        "a tip already filed for is not filed again, verdict or not"
    );
}

#[test]
fn a_wrong_first_try_gets_the_findings_and_lands_on_the_second_session() {
    let toy = Toy::new(&WRONG);
    toy.json(&["tracker", "drop", "2"]);
    for piped in [toy.lane(), toy.lander()] {
        let log = String::from_utf8(piped.stderr).unwrap();
        for event in ["job.launched", "check.ended"] {
            let logged = |line: &str| line.contains(" INFO ") && line.contains(event);
            assert!(log.lines().any(logged), "{event}: {log}");
        }
        assert!(!log.contains("  check "), "{log}");
    }
    let unit = &toy.units()[0];
    assert_eq!(
        (&unit["state"], &unit["attempt"]),
        (&"done".into(), &1.into())
    );
    let sessions = toy.logged("session.ended");
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    let checks: Vec<String> = toy
        .logged("check.ended")
        .iter()
        .map(|logged| logged["fields"]["verdict"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(checks, ["pass", "fail", "pass", "pass", "pass"]);
    let keyed: Vec<String> = toy
        .logged("check.keyed")
        .iter()
        .map(|logged| logged["fields"]["check"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        keyed,
        ["tests", "tests"],
        "the gate's tests ran in a tree of their own, once per try"
    );
    let fenced: Vec<bool> = toy
        .logged("job.launched")
        .iter()
        .filter(|logged| {
            logged["fields"]["argv"]
                .as_str()
                .is_some_and(|argv| argv.contains("unittest"))
        })
        .map(|logged| logged["fields"]["fenced"].as_bool().unwrap())
        .collect();
    assert_eq!(
        fenced,
        [true, true],
        "the gate's tests ran inside the fence outside their tree"
    );
    let second = toy.repo.join(".wf").join("prompts").join("t1.a1.s5.txt");
    let prompt = std::fs::read_to_string(&second).unwrap();
    assert!(
        prompt.contains("The last try did not pass: the check tests failed"),
        "{prompt}"
    );
    let titles = git(&toy.repo, &["log", "--format=%s", "origin/main"]);
    let titles: Vec<&str> = titles
        .lines()
        .filter(|title| title.starts_with("unit 1"))
        .collect();
    let [later, first] = titles[..] else {
        panic!("not two commits: {titles:?}");
    };
    assert_eq!(
        first,
        format!("unit 1: {}", unit["title"].as_str().unwrap())
    );
    assert!(
        later.starts_with("unit 1, attempt 1, session 2: "),
        "{later}"
    );
    assert!(services_left(&toy).is_empty());
}

const ON_A_TERMINAL: &str =
    "import os, pty, sys\nsys.exit(os.waitstatus_to_exitcode(pty.spawn(sys.argv[1:])))";

fn on_a_terminal(toy: &Toy, args: &[&str]) -> Command {
    let plain = toy.toy(args);
    let mut command = command_in_world("python3", &toy.root);
    command
        .args(["-c", ON_A_TERMINAL])
        .arg(plain.get_program())
        .args(plain.get_args())
        .current_dir(&toy.repo)
        .stdin(std::process::Stdio::null());
    for (name, value) in plain.get_envs() {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command
}

fn steps_in(printed: &str) -> Vec<String> {
    printed
        .lines()
        .map(|line| line.trim_end().to_owned())
        .filter(|line| !line.contains("awake.not_held") && !line.starts_with("scheduled function"))
        .collect()
}

#[test]
fn on_a_terminal_a_unit_that_fails_once_and_lands_is_told_in_ten_lines_with_the_failed_checks_file()
{
    let toy = Toy::new(&WRONG);
    toy.json(&["tracker", "drop", "2"]);
    let mut steps = Vec::new();
    for args in [
        &["lane", "--name", "t", "--until-empty"][..],
        &["lander", "--until-empty"],
    ] {
        let output = on_a_terminal(&toy, args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        steps.extend(steps_in(&String::from_utf8(output.stdout).unwrap()));
    }
    let title = toy.units()[0]["title"].as_str().unwrap().to_owned();
    let failed = toy
        .logged("check.ended")
        .iter()
        .find(|logged| logged["fields"]["verdict"] == "fail")
        .map(|logged| logged["fields"]["job"].as_i64().unwrap())
        .unwrap();
    let output = format!(".wf/jobs/{failed}.out");
    let commit = git(&toy.origin, &["rev-parse", "main"]);
    let expected = [
        (format!("unit 1 \"{title}\": started"), String::new()),
        (String::from("  session: done, "), String::new()),
        (
            String::from("  check tests: fail, "),
            format!(", output {output}"),
        ),
        (String::from("  session: done, "), String::new()),
        (String::from("  check tests: pass, "), String::new()),
        (
            String::from("unit 1 at attempt 1: handed off candidate 1 at "),
            String::new(),
        ),
        (format!("unit 1 \"{title}\": landing"), String::new()),
        (String::from("  check written tests: pass, "), String::new()),
        (
            String::from("unit 1 at attempt 1, candidate 1: landed "),
            format!("{commit}: unit now done"),
        ),
    ];
    assert_eq!(steps.len(), expected.len(), "{steps:#?}");
    for (step, (begins, ends)) in steps.iter().zip(&expected) {
        assert!(
            step.starts_with(begins.as_str()) && step.ends_with(ends.as_str()),
            "{step:?} is not {begins:?} to {ends:?} in {steps:#?}"
        );
    }
    let printed = std::fs::read_to_string(toy.repo.join(output)).unwrap();
    assert!(printed.contains("test_slugify"), "{printed}");
}

#[test]
fn on_a_terminal_an_idle_lane_says_so_once_and_not_at_every_look() {
    let toy = Toy::new(&RIGHT);
    for unit in ["1", "2"] {
        toy.json(&["tracker", "drop", unit]);
    }
    let shown = toy.root.join("shown");
    let mut lane = on_a_terminal(&toy, &["lane", "--name", "t", "--idle", "100ms"])
        .stdout(std::fs::File::create(&shown).unwrap())
        .spawn()
        .unwrap();
    wait_until("the lane says it idles", || {
        std::fs::read_to_string(&shown).unwrap().contains("idle: ")
    });
    std::thread::sleep(std::time::Duration::from_secs(1));
    lane.kill().unwrap();
    lane.wait().unwrap();
    let steps = steps_in(&std::fs::read_to_string(&shown).unwrap());
    assert_eq!(steps, ["idle: nothing to work now"]);
    assert_eq!(toy.logged("lane.idles").len(), 1);
}

#[test]
fn a_unit_stuck_after_a_failing_check_names_the_check_and_its_output_file() {
    let toy = Toy::new(&WRONG);
    std::fs::write(toy.root.join("impls/right/slugify.py"), WRONG[0].1).unwrap();
    toy.json(&["tracker", "drop", "2"]);
    toy.lane();
    let human = |args: &[&str]| {
        let output = toy.toy(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };

    let stuck = toy.json(&["status"])["needs_the_owner"]["stuck"][0].take();
    let check = &stuck["failed_check"];
    assert_eq!(
        (&check["check"], &check["ended"], &check["output"]["gone"]),
        (&"tests".into(), &"fail".into(), &false.into()),
        "{stuck}"
    );
    let path = PathBuf::from(check["output"]["path"].as_str().unwrap());
    let printed = std::fs::read_to_string(&path).unwrap();
    assert!(printed.contains("test_slugify"), "{printed}");
    let line = format!("check tests: fail (exit 1), output {}", path.display());
    let status = human(&["status"]);
    assert!(status.contains(&format!("    {line}\n")), "{status}");

    let steps = toy.json(&["tracker", "show", "1"])["last_attempt"].take();
    let steps = steps.as_array().unwrap();
    let kinds: Vec<(&str, &str)> = steps
        .iter()
        .map(|step| {
            (
                step["check"]
                    .as_str()
                    .unwrap_or(step["kind"].as_str().unwrap()),
                step["ended"].as_str().unwrap(),
            )
        })
        .collect();
    let round = [
        ("session", "done"),
        ("may change", "pass"),
        ("tests", "fail"),
    ];
    assert_eq!(kinds, [round, round, round].concat());
    assert_eq!(steps.last().unwrap(), check);
    for step in steps.iter().filter(|step| step["check"] != "may change") {
        let output = step["output"]["path"].as_str().unwrap();
        assert!(Path::new(output).exists(), "{step}");
    }
    let shown = human(&["tracker", "show", "1"]);
    assert!(
        shown.contains("last attempt (1):\n  session: done, output ")
            && shown.contains(&format!("  {line}\n")),
        "{shown}"
    );

    std::fs::remove_file(&path).unwrap();
    let gone = format!("output {} is gone\n", path.display());
    for command in [&["status"][..], &["tracker", "show", "1"]] {
        let said = human(command);
        assert!(said.contains(&gone), "{said}");
    }
    assert!(services_left(&toy).is_empty());
}

#[test]
fn a_landing_refused_for_a_conflict_puts_the_reason_in_the_next_attempts_prompt() {
    let toy = Toy::new(&RIGHT);
    toy.json(&["tracker", "drop", "2"]);
    toy.lane();
    let elsewhere = toy.root.join("elsewhere");
    git(
        &toy.root,
        &["clone", "-q", toy.origin.to_str().unwrap(), "elsewhere"],
    );
    std::fs::write(
        elsewhere.join("src/toy/slugify.py"),
        "def slugify(text):\n    return text.strip()\n",
    )
    .unwrap();
    git(&elsewhere, &["add", "-A"]);
    git(
        &elsewhere,
        &[
            "-c",
            "user.name=other",
            "-c",
            "user.email=other@localhost",
            "commit",
            "-q",
            "-m",
            "a change elsewhere",
        ],
    );
    git(&elsewhere, &["push", "-q", "origin", "main"]);
    let lander =
        String::from_utf8(toy.toy(&["lander", "--once"]).output().unwrap().stdout).unwrap();
    assert!(
        lander.contains(": refused: the work conflicts with"),
        "{lander}"
    );
    let shown = toy.json(&["tracker", "show", "1"]);
    assert_eq!(
        (&shown["unit"]["state"], &shown["unit"]["refusals"]),
        (&"queued".into(), &1.into())
    );
    assert!(
        shown["candidates"][0]["refusal"]["refusal"] == "conflict",
        "{shown}"
    );
    let lane = toy
        .toy(&["lane", "--name", "t", "--once"])
        .output()
        .unwrap();
    assert!(lane.status.success(), "{lane:?}");
    let prompt =
        std::fs::read_to_string(toy.repo.join(".wf").join("prompts").join("t1.a2.s2.txt")).unwrap();
    assert!(
        prompt.contains(
            "The last try did not pass when it was landed (once so far): the work conflicts with"
        ),
        "{prompt}"
    );
    assert!(prompt.contains("git rebase origin/main"), "{prompt}");
    assert!(services_left(&toy).is_empty());
}

#[test]
fn a_session_that_changes_a_file_outside_its_function_hears_which_and_lands_without_it() {
    let toy = Toy::new(&RIGHT);
    std::fs::write(toy.root.join("stray"), "").unwrap();
    toy.json(&["tracker", "drop", "2"]);
    toy.lane();
    let checks: Vec<(String, String)> = toy
        .logged("check.ended")
        .iter()
        .map(|logged| {
            (
                logged["fields"]["check"].as_str().unwrap().to_owned(),
                logged["fields"]["verdict"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        checks,
        [
            (String::from("may change"), String::from("fail")),
            (String::from("may change"), String::from("pass")),
            (String::from("tests"), String::from("pass")),
        ]
    );
    let second =
        std::fs::read_to_string(toy.repo.join(".wf").join("prompts").join("t1.a1.s4.txt")).unwrap();
    assert!(
        second.contains(
            "The last try did not pass: the check may change failed (changed files outside what this unit may change: notes.txt. Undo those changes"
        ),
        "{second}"
    );
    assert!(
        second.contains("This unit may change only:\n  src/toy/slugify.py\n"),
        "{second}"
    );
    let whole = |name: &str, shown: &Value| PathBuf::from(shown[name].as_str().unwrap());
    let ready = toy.json(&["tracker", "show", "1"]);
    let output = whole("last_session_output", &ready);
    assert!(output.is_file(), "{ready}");
    let branch = ready["branch"]["name"].as_str().unwrap();
    assert_eq!(
        ready["branch"]["commit"],
        git(&toy.repo, &["rev-parse", branch]).trim()
    );
    toy.lander();
    let landed = toy.json(&["tracker", "show", "1"]);
    assert_eq!(whole("last_session_output", &landed), output);
    for gone in ["branch", "work_tree"] {
        assert!(landed.get(gone).is_none(), "{gone}: {landed}");
    }
    let unit = &toy.units()[0];
    assert_eq!(
        (&unit["state"], &unit["attempt"]),
        (&"done".into(), &1.into())
    );
    let fresh = toy.root.join("fresh");
    git(
        &toy.root,
        &["clone", "-q", toy.origin.to_str().unwrap(), "fresh"],
    );
    assert!(!fresh.join("notes.txt").exists());
    assert!(services_left(&toy).is_empty());
}

#[test]
fn the_prompt_names_the_gathered_inputs_instead_of_where_the_tests_are() {
    let toy = Toy::new(&RIGHT);
    toy.json(&["tracker", "drop", "2"]);
    toy.lane();
    let prompt =
        std::fs::read_to_string(toy.repo.join(".wf").join("prompts").join("t1.a1.s2.txt")).unwrap();
    assert!(
        prompt.contains("Read these first: the harness gathered them for this unit before the session started.\n- `.wf-gathered/inputs.md` ("),
        "{prompt}"
    );
    assert!(!prompt.contains("Its tests are in"), "{prompt}");
    let gathered = toy.logged("gather.ended");
    assert_eq!(gathered.len(), 1, "{gathered:?}");
    assert_eq!(gathered[0]["fields"]["gathered"], "inputs.md");
    assert!(gathered[0]["fields"]["bytes"].as_i64().unwrap() > 0);
}

#[test]
fn the_inputs_hold_the_functions_tests_and_the_others_written_so_far() {
    let dir = tempfile::tempdir().unwrap();
    let seeded = toy::seed(dir.path(), &["slugify", "clamp", "roman"]).unwrap();
    std::fs::write(seeded.repo.join("src/toy/clamp.py"), RIGHT[1].1).unwrap();
    let inputs = toy::inputs_for("slugify", &seeded.repo).unwrap();
    let tests = std::fs::read_to_string(seeded.repo.join("tests/test_slugify.py")).unwrap();
    assert!(inputs.starts_with("# Inputs for `slugify`\n"), "{inputs}");
    assert!(inputs.contains(&tests), "{inputs}");
    assert!(
        inputs.contains(&format!(
            "- `clamp`, written:\n\n```python\n{}```",
            RIGHT[1].1
        )),
        "{inputs}"
    );
    assert!(inputs.contains("- `roman`: not written yet"), "{inputs}");
    assert!(!inputs.contains("`slugify`:"), "{inputs}");
    assert!(!inputs.contains("__init__"), "{inputs}");
    let missing = toy::inputs_for("chunks", &seeded.repo).unwrap_err();
    assert!(
        missing.to_string().starts_with("tests/test_chunks.py: "),
        "{missing}"
    );
}

#[test]
fn the_landing_tests_are_those_of_the_functions_written_in_the_tree_and_none_skip() {
    let dir = tempfile::tempdir().unwrap();
    let seeded = toy::seed(dir.path(), &["slugify", "clamp", "roman"]).unwrap();
    for function in &toy::FUNCTIONS {
        assert!(!function.test_file().contains("skip"), "{}", function.name);
    }
    assert_eq!(
        toy::landing_test_modules(&seeded.repo).unwrap(),
        Vec::<String>::new(),
        "a stub's tests wait until it is written, so the check says the same of a tree whichever unit runs it"
    );
    for (name, code) in RIGHT {
        std::fs::write(seeded.repo.join("src/toy").join(format!("{name}.py")), code).unwrap();
    }
    assert_eq!(
        toy::landing_test_modules(&seeded.repo).unwrap(),
        ["tests.test_clamp", "tests.test_slugify"]
    );
    let landing = command_in_world(env!("CARGO_BIN_EXE_toy-landing-tests"), dir.path())
        .current_dir(&seeded.repo)
        .output()
        .unwrap();
    assert!(landing.status.success(), "{landing:?}");
    let ran = String::from_utf8_lossy(&landing.stderr).into_owned();
    assert!(ran.contains("Ran 5 tests"), "{ran}");
    assert!(!ran.contains("skipped"), "{ran}");
    let whole = Command::new("python3")
        .args(["-m", "unittest", "discover", "-q", "-s", "tests"])
        .current_dir(&seeded.repo)
        .output()
        .unwrap();
    assert!(
        !whole.status.success(),
        "roman is still a stub and its tests no longer skip themselves: {whole:?}"
    );
}

fn landing_checks(toy: &Toy) -> Vec<(String, String)> {
    toy.logged("check.ended")
        .iter()
        .filter(|logged| logged["fields"]["check"] == "written tests")
        .map(|logged| {
            (
                logged["fields"]["check"].as_str().unwrap().to_owned(),
                logged["fields"]["verdict"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn a_landing_while_another_function_is_still_a_stub_passes() {
    let toy = Toy::new(&RIGHT);
    toy.json(&["tracker", "drop", "2"]);
    toy.lane();
    toy.lander();
    let unit = &toy.units()[0];
    assert_eq!(unit["state"], "done", "{unit}");
    assert_eq!(
        landing_checks(&toy),
        [(String::from("written tests"), String::from("pass"))]
    );
    let landed = toy.root.join("landed");
    git(
        &toy.root,
        &["clone", "-q", toy.origin.to_str().unwrap(), "landed"],
    );
    assert!(
        std::fs::read_to_string(landed.join("src/toy/clamp.py"))
            .unwrap()
            .contains(toy::NOT_WRITTEN)
    );
    assert!(services_left(&toy).is_empty());
}

fn push_from_elsewhere(toy: &Toy, file: &str, edit: impl FnOnce(String) -> String, message: &str) {
    let elsewhere = toy.root.join("elsewhere");
    git(
        &toy.root,
        &["clone", "-q", toy.origin.to_str().unwrap(), "elsewhere"],
    );
    let path = elsewhere.join(file);
    let edited = edit(std::fs::read_to_string(&path).unwrap_or_default());
    std::fs::write(&path, edited).unwrap();
    git(&elsewhere, &["add", "-A"]);
    git(
        &elsewhere,
        &[
            "-c",
            "user.name=other",
            "-c",
            "user.email=other@localhost",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
    git(&elsewhere, &["push", "-q", "origin", "main"]);
}

#[test]
fn a_landing_whose_rebased_tree_breaks_a_written_functions_tests_is_refused() {
    let toy = Toy::new(&RIGHT);
    toy.json(&["tracker", "drop", "2"]);
    toy.lane();
    push_from_elsewhere(
        &toy,
        "tests/test_slugify.py",
        |tests| {
            tests.replace(
                "    def test_nothing_left_is_empty(self):",
                "    def test_underscores_stay(self):\n        self.assertEqual(slugify(\"a_b\"), \"a_b\")\n\n    def test_nothing_left_is_empty(self):",
            )
        },
        "slugify, a test added elsewhere",
    );
    let lander = toy.toy(&["lander", "--once"]).output().unwrap();
    let printed = String::from_utf8(lander.stdout).unwrap();
    assert!(
        printed.contains(": refused: the landing check written tests failed"),
        "the lane never saw the new test, the rebased tree has it, and at the branch's tip slugify is a stub so its tests wait: {printed}"
    );
    let shown = toy.json(&["tracker", "show", "1"]);
    assert_eq!(shown["unit"]["state"], "queued", "{shown}");
    let refusal = shown["candidates"][0]["refusal"].to_string();
    assert!(refusal.contains("test_underscores_stay"), "{refusal}");
    assert!(services_left(&toy).is_empty());
}

#[test]
fn a_landing_onto_a_branch_whose_written_function_fails_its_tests_is_put_back_not_refused() {
    let toy = Toy::new(&RIGHT);
    toy.json(&["tracker", "drop", "2"]);
    toy.lane();
    push_from_elsewhere(
        &toy,
        "src/toy/clamp.py",
        |_| WRONG[1].1.to_owned(),
        "clamp, written wrong elsewhere",
    );
    let lander = toy.toy(&["lander", "--once"]).output().unwrap();
    let printed = String::from_utf8(lander.stdout).unwrap();
    assert!(
        printed
            .contains(": branch_broken: the landing check written tests fails at the branch's tip"),
        "clamp fails its tests on the branch itself: {printed}"
    );
    let shown = toy.json(&["tracker", "show", "1"]);
    assert_eq!(
        (&shown["unit"]["state"], &shown["unit"]["refusals"]),
        (&Value::from("ready_to_land"), &Value::from(0)),
        "{shown}"
    );
    assert_eq!(shown["candidates"][0]["put_backs"], 0, "{shown}");
    assert!(services_left(&toy).is_empty());
}

#[test]
fn a_filed_unit_names_its_function_in_the_payload_not_the_title() {
    let toy = Toy::new(&[]);
    let units = toy.units();
    let named: Vec<(&Value, &Value, &Value)> = units
        .iter()
        .map(|unit| (&unit["payload"]["function"], &unit["key"], &unit["title"]))
        .collect();
    assert_eq!(
        named,
        vec![
            (
                &Value::from("slugify"),
                &Value::from("toy/slugify"),
                &Value::from("Write slugify")
            ),
            (
                &Value::from("clamp"),
                &Value::from("toy/clamp"),
                &Value::from("Write clamp")
            ),
        ]
    );
    toy.json(&["tracker", "drop", "2"]);
    toy.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
    assert_eq!(
        toy.units().len(),
        2,
        "a function the owner dropped is not filed again"
    );
}

#[test]
fn a_lane_started_with_only_works_just_the_units_carrying_its_label() {
    let toy = Toy::new(&[("slugify", RIGHT[0].1), ("clamp", RIGHT[1].1)]);
    let added = toy
        .toy(&["tracker", "label", "2", "+small"])
        .output()
        .unwrap();
    assert!(added.status.success(), "{added:?}");
    toy.run_until_empty(&["lane", "--name", "t", "--until-empty", "--only", "small"]);
    let units = toy.units();
    let states: Vec<(&Value, &Value)> = units
        .iter()
        .map(|unit| (&unit["payload"]["function"], &unit["state"]))
        .collect();
    assert_eq!(
        states,
        vec![
            (&Value::from("slugify"), &Value::from("queued")),
            (&Value::from("clamp"), &Value::from("ready_to_land")),
        ]
    );
    let waited = toy.logged("lane.only_other_labels");
    assert_eq!(waited.len(), 1, "{waited:?}");
}

#[test]
fn a_suite_unit_runs_the_whole_suite_with_no_session_and_lands_nothing() {
    let toy = Toy::new(&RIGHT);
    toy.json(&["tracker", "drop", "1"]);
    toy.json(&["tracker", "drop", "2"]);
    let remote_before = git(&toy.origin, &["rev-parse", "main"]);
    toy.json(&["tracker", "add", "run the whole suite", "--kind", "suite"]);
    let lane = toy.lane();
    let printed = String::from_utf8(lane.stdout).unwrap();
    assert!(
        printed.contains("unit 3 at attempt 1: finished"),
        "{printed}"
    );
    let unit = &toy.units()[2];
    assert_eq!(unit["state"], "done", "{unit}");
    assert_eq!(git(&toy.origin, &["rev-parse", "main"]), remote_before);
    assert!(toy.logged("session.ended").is_empty());
    let ran = toy.logged("run.step_ended");
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(ran[0]["fields"]["run"], "suite");
    assert_eq!(ran[0]["fields"]["ended"], "exited");
    assert!(services_left(&toy).is_empty(), "{:?}", services_left(&toy));
}

#[test]
fn a_reviewed_unit_is_reviewed_once_it_passes_the_gate_hears_the_findings_and_lands() {
    let toy = Toy::unfiled(&WRONG);
    toy.json(&[
        "tracker",
        "add",
        "Write clamp",
        "--kind",
        toy::REVIEWED,
        "--key",
        "toy/clamp",
        "--payload",
        r#"{"function":"clamp"}"#,
        "--body",
        "Return value limited to the range from low to high; clamp(0, 1, 9) is 0.",
    ]);
    toy.lane();
    toy.lander();
    let unit = &toy.units()[0];
    assert_eq!(
        (&unit["state"], &unit["attempt"]),
        (&"done".into(), &1.into())
    );
    let reviews: Vec<String> = toy
        .logged("review.ended")
        .iter()
        .map(|logged| logged["fields"]["reviewed"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(reviews, ["fix", "pass"]);
    let sessions: Vec<Value> = toy
        .logged("session.ended")
        .into_iter()
        .filter(|logged| logged["fields"]["unit"] == 1)
        .collect();
    assert_eq!(sessions.len(), 3, "{sessions:#?}");
    let prompts = toy.repo.join(".wf").join("prompts");
    let mut asked: Vec<String> = std::fs::read_dir(&prompts)
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    asked.retain(|prompt| prompt.starts_with("Keep working on the function `clamp`"));
    assert_eq!(asked.len(), 2);
    let findings = "clamp returns 0 for clamp(0, 1, 9); it must return 1";
    assert_eq!(
        asked
            .iter()
            .filter(|prompt| prompt.contains(findings))
            .count(),
        1,
        "{asked:?}"
    );
    assert_eq!(
        git(&toy.origin, &["show", "main:src/toy/clamp.py"]),
        RIGHT[1].1.trim_end()
    );
}

#[test]
fn usage_shows_the_machines_reading_and_that_lanes_are_paused_for_it() {
    let toy = Toy::new(&[]);
    let shown = toy.json(&["usage"]);
    assert_eq!(shown["windows"], serde_json::json!([]));
    assert_eq!(shown["paused"], Value::Null);
    let reset = "2100-01-01T05:00:00Z";
    std::fs::write(
        toy.root.join("usage.json"),
        serde_json::json!({
            "five_hour": {"used_percent": 95, "resets_at": reset, "read_at": "2026-01-01T00:00:00Z"},
        })
        .to_string(),
    )
    .unwrap();
    let script = toy.json(&["usage"]);
    assert_eq!(script["paused"], Value::Null);
    assert_eq!(script["provider"], Value::Null);
    let output = toy
        .toy(&["--json", "usage"])
        .env_remove("TOY_WORKER")
        .output()
        .unwrap();
    let shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(shown["provider"], "claude");
    assert_eq!(shown["windows"][0]["window"], "five_hour");
    assert_eq!(shown["windows"][0]["used_percent"], 95);
    assert_eq!(shown["paused"]["until"], reset);
    let human = toy
        .toy(&["usage"])
        .env_remove("TOY_WORKER")
        .output()
        .unwrap();
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("5-hour window: 95% used"), "{human}");
    assert!(human.contains("lanes are paused until"), "{human}");
    assert!(
        human.contains("lanes pause below 8% of the 5-hour window left: the factory's default"),
        "{human}"
    );
}

#[test]
fn usage_names_the_provider_that_cannot_serve_why_and_when_the_wait_ends() {
    let toy = Toy::new(&[]);
    let until = "2100-01-01T05:00:00Z";
    let outage = serde_json::json!({
        "at": "2026-01-01T00:00:00Z", "until": until, "doubles_after": until, "in_a_row": 3, "why": "API Error: Overloaded",
    });
    std::fs::write(
        toy.root.join("usage.json"),
        serde_json::json!({ "outage": outage }).to_string(),
    )
    .unwrap();
    let usage = |args: &[&str]| {
        let output = toy.toy(args).env_remove("TOY_WORKER").output().unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    let shown: Value = serde_json::from_str(&usage(&["--json", "usage"])).unwrap();
    assert_eq!(shown["provider"], "claude");
    assert_eq!(shown["outage"], outage);
    assert_eq!(shown["paused"]["until"], until);
    let human = usage(&["usage"]);
    assert!(human.starts_with("claude\n"), "{human}");
    assert!(
        human.contains("could not serve sessions 3 times in a row (API Error: Overloaded)"),
        "{human}"
    );
}

#[test]
fn a_unit_waiting_on_a_question_lets_its_lane_work_others_and_finishes_once_answered() {
    let toy = Toy::new(&RIGHT);
    toy.json(&[
        "tracker",
        "question",
        "add",
        "Go ahead?",
        "--name",
        "go-ahead",
    ]);
    toy.json(&[
        "tracker",
        "add",
        "wait for the owner",
        "--kind",
        toy::WAITS,
        "--payload",
        r#"{"question":"go-ahead"}"#,
        "--priority",
        "1",
    ]);
    toy.lane();
    let text = |args: &[&str]| {
        let output = toy.toy(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let listed = text(&["tracker", "list"]);
    assert!(
        listed.contains(
            "    only the owner can move it: q:1 \"Go ahead?\" is open: answer or withdraw it"
        ),
        "{listed}"
    );
    let shown = text(&["tracker", "show", "3"]);
    assert!(shown.starts_with("unit 3: waiting (attempt 1)"), "{shown}");
    assert!(shown.contains("\nwaits since "), "{shown}");
    assert!(
        shown.contains("\n  q:1 \"Go ahead?\": still going (open)\n"),
        "{shown}"
    );
    toy.lander();
    let landed: Vec<Value> = toy
        .units()
        .iter()
        .map(|unit| unit["state"].clone())
        .collect();
    assert_eq!(
        landed,
        ["waiting", "done", "done"],
        "the other units landed while the first waited"
    );
    toy.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
    toy.lane();
    let measurement = toy.json(&["tracker", "show", "4"]);
    assert_eq!(measurement["unit"]["kind"], toy::MEASURING, "{measurement}");
    assert_eq!(measurement["unit"]["state"], "done", "{measurement}");
    toy.json(&["tracker", "answer", "go-ahead", "--note", "yes, go"]);
    toy.lane();
    let mut transitions: Vec<(i64, i64, String, String)> = Vec::new();
    for unit in toy.units() {
        assert_eq!(unit["state"], "done", "{unit}");
        assert_eq!(unit["attempt"], 1, "{unit}");
        let id = unit["id"].as_i64().unwrap();
        let shown = toy.json(&["tracker", "show", &id.to_string()]);
        for transition in shown["transitions"].as_array().unwrap() {
            transitions.push((
                transition["id"].as_i64().unwrap(),
                id,
                transition["event"].as_str().unwrap().to_owned(),
                transition["actor"].as_str().unwrap().to_owned(),
            ));
        }
    }
    transitions.sort();
    let lane: Vec<(i64, &str)> = transitions
        .iter()
        .filter(|(.., actor)| actor == "t")
        .map(|(_, unit, event, _)| (*unit, event.as_str()))
        .collect();
    assert_eq!(
        &lane[..3],
        [(3, "claim"), (3, "suspend"), (1, "claim")],
        "{transitions:?}"
    );
    assert_eq!(
        &lane[lane.len() - 2..],
        [(3, "resume"), (3, "finish")],
        "{transitions:?}"
    );
    let shown = toy.json(&["tracker", "show", "3"]);
    let last = shown["transitions"].as_array().unwrap().last().unwrap();
    assert_eq!(last["event"], "finish");
    assert_eq!(
        last["note"],
        "finished: q:1 \"Go ahead?\": answered: yes, go"
    );
}

fn adds_a_check_then_waits(observes: bool) -> Toy {
    let toy = Toy::unfiled(&RIGHT);
    toy.json(&[
        "tracker",
        "question",
        "add",
        "Go ahead?",
        "--name",
        "go-ahead",
    ]);
    let payload = format!(r#"{{"check":"pairs","question":"go-ahead","observes":{observes}}}"#);
    toy.json(&[
        "tracker",
        "add",
        "add the pairs check",
        "--kind",
        toy::ADDS_A_CHECK,
        "--payload",
        &payload,
    ]);
    toy.lane();
    let waiting = toy.json(&["tracker", "show", "1"]);
    assert_eq!(waiting["unit"]["state"], "waiting", "{waiting}");
    toy.json(&["tracker", "answer", "go-ahead", "--note", "yes"]);
    toy.lane();
    toy
}

fn sessions_that_added_a_check(toy: &Toy) -> Vec<String> {
    std::fs::read_to_string(toy.root.join("added"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn a_unit_whose_session_adds_a_check_is_resumed_from_its_wait_and_lands_with_the_new_check_in_its_gate()
 {
    let toy = adds_a_check_then_waits(true);
    toy.lander();
    let unit = toy.json(&["tracker", "show", "1"]);
    assert_eq!(
        (&unit["unit"]["state"], &unit["unit"]["attempt"]),
        (&"done".into(), &1.into()),
        "{unit}"
    );
    assert_eq!(
        sessions_that_added_a_check(&toy),
        ["pairs"],
        "the session ran once"
    );
    let pairs: Vec<String> = toy
        .logged("check.ended")
        .iter()
        .filter(|logged| logged["fields"]["check"] == "pairs")
        .map(|logged| logged["fields"]["verdict"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        !pairs.is_empty() && pairs.iter().all(|verdict| verdict == "pass"),
        "the gate and the landing ran the check the session added: {pairs:?}"
    );
    git(&toy.origin, &["cat-file", "-e", "main:checks/pairs.sh"]);
}

#[test]
fn a_unit_that_lists_its_checks_from_the_live_tree_diverges_on_resume_and_names_observe() {
    let toy = adds_a_check_then_waits(false);
    let unit = toy.json(&["tracker", "show", "1"]);
    assert_eq!(unit["unit"]["state"], "stuck", "{unit}");
    let note = unit["transitions"].as_array().unwrap().last().unwrap()["note"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        note.ends_with(wf::ONLY_MAY_RUN_DIFFERS),
        "the owner hears the session's may_run alone changed, and the fix: {note}"
    );
    assert_eq!(sessions_that_added_a_check(&toy), ["pairs"]);
}

#[test]
fn a_whole_unit_files_a_child_per_unwritten_function_waits_for_them_and_measures_the_tip() {
    let toy = Toy::unfiled(&RIGHT);
    file_whole(&toy, &["slugify", "clamp"]);
    lane_and_lander(&toy);
    let units = toy.units();
    let seen: Vec<(Value, Value, Value, Value)> = units
        .iter()
        .map(|unit| {
            (
                unit["id"].clone(),
                unit["kind"].clone(),
                unit["state"].clone(),
                unit.get("key").cloned().unwrap_or(Value::Null),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            (1.into(), toy::WHOLE.into(), "done".into(), Value::Null),
            (2.into(), "unit".into(), "done".into(), Value::Null),
            (3.into(), "unit".into(), "done".into(), Value::Null),
        ],
        "the scheduled function files nothing while a whole unit is open, and a child carries no key of its own"
    );
    let tip = git(&toy.origin, &["rev-parse", "main"]);
    let shown = toy.json(&["tracker", "show", "1"]);
    let note = shown["transitions"].as_array().unwrap().last().unwrap()["note"]
        .as_str()
        .unwrap()
        .to_owned();
    for name in ["slugify", "clamp"] {
        assert!(
            note.contains(&format!("\"Write {name}\": done, landed ")),
            "{note}"
        );
    }
    assert!(note.contains("stalled: none;"), "{note}");
    assert!(
        note.ends_with(&format!("measured suite pass at {tip}")),
        "the parent measured the tip after its children landed, not its own old tree: {note}"
    );
    let children: Vec<(Value, Value)> = shown["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|child| (child["key"].clone(), child["unit"]["id"].clone()))
        .collect();
    assert_eq!(
        children,
        [("slugify".into(), 2.into()), ("clamp".into(), 3.into())]
    );
    let shown = toy.json(&["tracker", "show", "3"]);
    assert_eq!(shown["parent"]["unit"]["id"], 1);
}

fn file_whole(toy: &Toy, functions: &[&str]) {
    let payload = serde_json::json!({ "functions": functions }).to_string();
    toy.json(&[
        "tracker",
        "add",
        "write every function",
        "--kind",
        toy::WHOLE,
        "--payload",
        &payload,
    ]);
}

fn lane_and_lander(toy: &Toy) {
    std::thread::scope(|both| {
        both.spawn(|| toy.lane());
        both.spawn(|| toy.lander());
    });
}

fn state_and_last_note(toy: &Toy, unit: &str) -> (String, String) {
    let shown = toy.json(&["tracker", "show", unit]);
    let last = shown["transitions"].as_array().unwrap().last().unwrap();
    (
        shown["unit"]["state"].as_str().unwrap().to_owned(),
        last["note"].as_str().unwrap().to_owned(),
    )
}

#[test]
fn a_whole_unit_with_a_stuck_child_ends_stuck_and_names_the_function_and_the_child() {
    let toy = Toy::unfiled(&[RIGHT[0], WRONG[1]]);
    std::fs::write(toy.root.join("impls/right/clamp.py"), WRONG[1].1).unwrap();
    file_whole(&toy, &["clamp"]);
    lane_and_lander(&toy);
    assert_eq!(state_and_last_note(&toy, "2").0, "stuck");
    let (state, note) = state_and_last_note(&toy, "1");
    assert_eq!(state, "stuck", "{note}");
    assert!(
        note.contains("clamp is not written (unit 2 \"Write clamp\": stuck"),
        "{note}"
    );
    assert!(note.contains("measured suite fail (exit 1) at "), "{note}");
}

#[test]
fn a_whole_unit_with_a_dropped_child_ends_stuck_and_finishes_once_another_unit_lands_the_function()
{
    let toy = Toy::unfiled(&RIGHT);
    file_whole(&toy, &["slugify", "clamp"]);
    toy.run_until_empty(&["lane", "--name", "t", "--once"]);
    toy.json(&["tracker", "drop", "3", "--note", "not wanted now"]);
    lane_and_lander(&toy);
    let (state, note) = state_and_last_note(&toy, "1");
    assert_eq!(state, "stuck", "{note}");
    assert!(
        note.contains("clamp is not written (unit 3 \"Write clamp\": dropped: not wanted now)"),
        "{note}"
    );
    assert!(!note.contains("slugify is not written"), "{note}");

    toy.json(&[
        "tracker",
        "add",
        "Write clamp after all",
        "--payload",
        r#"{"function":"clamp"}"#,
    ]);
    lane_and_lander(&toy);
    assert_eq!(state_and_last_note(&toy, "4").0, "done");
    toy.json(&["tracker", "requeue", "1", "--note", "clamp has landed"]);
    toy.lane();
    let (state, note) = state_and_last_note(&toy, "1");
    assert_eq!(state, "done", "{note}");
    let tip = git(&toy.origin, &["rev-parse", "main"]);
    assert!(
        note.ends_with(&format!("measured suite pass at {tip}")),
        "{note}"
    );
    assert_eq!(toy.units().len(), 4, "the requeued unit files nothing");
}

#[test]
fn a_whole_unit_whose_children_all_landed_ends_stuck_unless_the_suite_passes_at_the_tip() {
    let toy = Toy::unfiled(&RIGHT);
    let push_suite_file = |suite_file: &str| {
        push_from_elsewhere(
            &toy,
            "tests/test_pair.py",
            |_| suite_file.to_owned(),
            "a test of both functions",
        );
        std::fs::remove_dir_all(toy.root.join("elsewhere")).unwrap();
    };
    let stuck_with_every_function_written = || {
        let (state, note) = state_and_last_note(&toy, "1");
        assert_eq!(state, "stuck", "{note}");
        assert!(note.contains("every function is written; "), "{note}");
        note
    };

    push_suite_file(
        "import unittest\n\n\nclass TestPair(unittest.TestCase):\n    def test_pair(self):\n        self.fail(\"the pair disagrees\")\n",
    );
    file_whole(&toy, &["slugify", "clamp"]);
    lane_and_lander(&toy);
    for child in ["2", "3"] {
        assert_eq!(state_and_last_note(&toy, child).0, "done");
    }
    let note = stuck_with_every_function_written();
    assert!(note.contains("measured suite fail (exit 1) at "), "{note}");
    let (_, output) = note.split_once("The end of suite's output:\n").unwrap();
    assert!(output.contains("the pair disagrees"), "{note}");

    push_suite_file("import os\n\nos._exit(75)\n");
    toy.json(&["tracker", "requeue", "1", "--note", "the suite changed"]);
    toy.lane();
    let note = stuck_with_every_function_written();
    assert!(note.contains("measured suite no verdict ("), "{note}");
    assert!(!note.contains("The end of"), "{note}");
    assert_eq!(toy.units().len(), 3, "the requeued unit files nothing");
}

#[test]
fn the_scheduled_function_does_not_file_a_function_an_open_child_already_writes() {
    let toy = Toy::unfiled(&RIGHT);
    toy.json(&[
        "tracker",
        "add",
        "Write slugify",
        "--payload",
        r#"{"function":"slugify"}"#,
    ]);
    toy.json(&["schedule", "run", toy::FILE_UNWRITTEN]);
    let filed: Vec<(Value, Value)> = toy
        .units()
        .iter()
        .map(|unit| {
            (
                unit.get("key").cloned().unwrap_or(Value::Null),
                unit["payload"]["function"].clone(),
            )
        })
        .collect();
    assert_eq!(
        filed,
        [
            (Value::Null, "slugify".into()),
            ("toy/clamp".into(), "clamp".into())
        ],
        "a child left open after its parent was dropped is not filed again beside it"
    );
}

#[test]
fn a_unit_that_starts_a_job_lets_its_lane_work_others_while_it_runs_and_finishes_once_it_ends() {
    let toy = Toy::new(&RIGHT);
    toy.json(&[
        "tracker",
        "add",
        "sleep a while",
        "--kind",
        toy::STARTS,
        "--payload",
        r#"{"seconds":20}"#,
        "--priority",
        "1",
    ]);
    toy.lane();
    let mut transitions: Vec<(i64, i64, String, String)> = Vec::new();
    for unit in toy.units() {
        let id = unit["id"].as_i64().unwrap();
        let shown = toy.json(&["tracker", "show", &id.to_string()]);
        for transition in shown["transitions"].as_array().unwrap() {
            transitions.push((
                transition["id"].as_i64().unwrap(),
                id,
                transition["event"].as_str().unwrap().to_owned(),
                transition["note"].as_str().unwrap().to_owned(),
            ));
        }
    }
    transitions.sort();
    let events: Vec<(i64, &str)> = transitions
        .iter()
        .map(|(_, unit, event, _)| (*unit, event.as_str()))
        .collect();
    assert_eq!(
        &events[..3],
        [(3, "claim"), (3, "suspend"), (1, "claim")],
        "{transitions:?}"
    );
    let handed_off = events
        .iter()
        .position(|event| *event == (1, "hand_off"))
        .unwrap();
    let resumed = events
        .iter()
        .position(|event| *event == (3, "resume"))
        .unwrap();
    assert!(
        handed_off < resumed,
        "the lane handed off another unit while the job ran: {transitions:?}"
    );
    let (.., last_event, note) = transitions
        .iter()
        .rfind(|(_, unit, ..)| *unit == 3)
        .unwrap();
    assert_eq!(last_event, "finish");
    assert!(
        note.starts_with("finished: the job ran: exit 0 after "),
        "{note}"
    );
    toy.lander();
    let states: Vec<Value> = toy
        .units()
        .iter()
        .map(|unit| unit["state"].clone())
        .collect();
    assert_eq!(states, ["done", "done", "done"]);
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    panic!("{what} did not happen within two minutes");
}

#[test]
fn status_says_that_no_lander_runs_until_one_does_even_one_busy_on_another_unit() {
    let toy = Toy::new(&RIGHT);
    toy.lane();
    let waiting = || toy.json(&["status"])["needs_the_owner"]["no_lander"].take();
    assert_eq!(waiting()[0]["units"], serde_json::json!([1, 2]));
    let said = String::from_utf8(toy.toy(&["status"]).output().unwrap().stdout).unwrap();
    assert!(
        said.contains("2 units wait to land on main since ")
            && said.contains("no lander runs to land them. Run `lander`, or `up --lanes 1`"),
        "{said}"
    );

    let (pushing, go) = (toy.root.join("pushing"), toy.root.join("go"));
    os::write_program(
        toy.origin.join("hooks/pre-receive"),
        format!(
            "#!/bin/bash\nset -eu\ntouch \"{pushing}\"\ngo=\"{go}\"\n{waits}\n",
            pushing = pushing.display(),
            go = go.display(),
            waits = test_services::wait_in_sh!(until r#"[ -e "$go" ]"#, "the test to let the push through"),
        ),
    )
    .unwrap();
    let busy = std::thread::scope(|both| {
        let lander = both.spawn(|| toy.lander());
        wait_until("the first landing's push", || pushing.exists());
        let shown = toy.toy(&["--json", "status"]).output();
        std::fs::write(&go, "").unwrap();
        lander.join().unwrap();
        serde_json::from_slice::<Value>(&shown.unwrap().stdout).unwrap()
    });
    assert_eq!(
        (&busy["counts"]["landing"], &busy["counts"]["ready_to_land"]),
        (&1.into(), &1.into()),
        "{busy}"
    );
    assert!(busy["needs_the_owner"]["no_lander"].is_null(), "{busy}");
    assert!(waiting().is_null());
    assert!(services_left(&toy).is_empty());
}

struct OwnersSession {
    server: std::process::Child,
    answers: std::io::BufReader<std::process::ChildStdout>,
}

impl OwnersSession {
    fn open(toy: &Toy) -> OwnersSession {
        let mut server = toy
            .toy(&["mcp"])
            .env("XDG_CONFIG_HOME", toy.root.join("config"))
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env_remove("T3CODE_THREAD_ID")
            .env_remove("T3CODE_HOME")
            .env("CLAUDE_CONFIG_DIR", toy.root.join("no-claude"))
            .env("CLAUDE_CODE_SESSION_ID", "an-owners-session")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let answers = std::io::BufReader::new(server.stdout.take().unwrap());
        let mut session = OwnersSession { server, answers };
        session.request(
            "initialize",
            &serde_json::json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        session
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        let request =
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.server.stdin.as_mut().unwrap(), "{request}").unwrap();
        let mut line = String::new();
        self.answers.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
    }

    fn submit_slugify(&mut self, toy: &Toy) -> String {
        let tree = toy.repo.join(".wf/work/unit-1-a1");
        std::fs::write(tree.join("src/toy/slugify.py"), RIGHT[0].1).unwrap();
        git(&tree, &["commit", "-q", "-am", "slugify"]);
        self.answered(
            "submit",
            &serde_json::json!({"outcome": "done", "report": "wrote slugify", "wait_seconds": 120}),
        )
    }

    fn answered(&mut self, tool: &str, arguments: &Value) -> String {
        let params = serde_json::json!({"name": tool, "arguments": arguments});
        let result = self.request("tools/call", &params)["result"].take();
        assert_eq!(result["isError"], false, "{tool}: {result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }
}

impl Drop for OwnersSession {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[test]
fn a_session_under_the_supervisor_hears_at_take_that_the_lander_cannot_land_its_work_here() {
    let toy = Toy::unfiled(&RIGHT);
    toy.json(&["tracker", "add", "--kind", toy::UNDOES, "Restore slugify"]);
    let config = toy.root.join("config/wf");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("machine.toml"), "job_runner = \"supervisor\"\n").unwrap();
    let mut session = OwnersSession::open(&toy);
    let asked = session.answered("take", &serde_json::json!({"unit": 1, "wait_seconds": 60}));
    assert!(
        asked.contains("Its program asks")
            && asked.contains("cannot land here through wf's lander")
            && asked.contains("Linux with a systemd user session"),
        "{asked}"
    );
    let ended = session.submit_slugify(&toy);
    assert!(
        ended.contains("handed off")
            && ended.contains("cannot land here")
            && !ended.contains("Run `lander`"),
        "{ended}"
    );
}

#[test]
fn an_owners_session_hears_at_the_hand_off_that_no_lander_runs() {
    let toy = Toy::new(&RIGHT);
    let mut session = OwnersSession::open(&toy);
    let asked = session.answered("take", &serde_json::json!({"unit": 1, "wait_seconds": 60}));
    assert!(!asked.contains("cannot land here"), "{asked}");
    let ended = session.submit_slugify(&toy);
    assert!(
        ended.contains("unit 1 at attempt 1: handed off")
            && ended.contains("1 unit waits to land on main since ")
            && ended.contains("no lander runs to land it. Run `lander`, or `up --lanes 1`")
            && ended.contains("This session holds no unit now"),
        "{ended}"
    );
    assert!(services_left(&toy).is_empty());
}

#[test]
fn a_lane_whose_store_moved_mid_session_ends_with_75_and_leaves_the_session_and_its_tree_to_the_lane_after_it()
 {
    let toy = Toy::new(&RIGHT);
    let started = toy.root.join("session-started");
    let go = toy.root.join("go");
    std::fs::rename(
        toy.root.join("worker.sh"),
        toy.root.join("worker-after-go.sh"),
    )
    .unwrap();
    os::write_program(
        toy.root.join("worker.sh"),
        format!(
            "#!/bin/bash\nset -eu\ntouch \"{started}\"\ngo=\"{go}\"\n{waits}\nexec \"{after}\"\n",
            started = started.display(),
            go = go.display(),
            waits = test_services::wait_in_sh!(until r#"[ -e "$go" ]"#, "the test to let the worker go on"),
            after = toy.root.join("worker-after-go.sh").display(),
        ),
    )
    .unwrap();
    let lane = toy
        .toy(&["lane", "--name", "t", "--until-empty"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    wait_until("the session starting", || started.exists());
    let state = rusqlite::Connection::open(toy.repo.join(".wf").join("state.db")).unwrap();
    let version: i64 = state
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    let session: String = state
        .query_row(
            "SELECT name FROM job WHERE state IN ('launching', 'running')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    state
        .pragma_update(None, "user_version", version + 1)
        .unwrap();
    let ended = lane.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&ended.stderr);
    assert_eq!(ended.status.code(), Some(75), "{ended:?}");
    assert!(
        said.contains("store.moved")
            && said.contains(&format!(
                "moved to schema version {} under this process, whose wf build understands {version}",
                version + 1
            )),
        "{said}"
    );
    let active = Command::new("systemctl")
        .args(["--user", "is-active", &format!("{session}.service")])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&active.stdout).trim(),
        "active",
        "the session's job runs on"
    );
    let tree = toy.repo.join(".wf").join("work").join("unit-1-a1");
    assert!(tree.join("src").exists(), "{} was removed", tree.display());
    assert_eq!(
        state
            .query_row("SELECT state FROM unit WHERE id = 1", [], |row| row
                .get::<_, String>(0))
            .unwrap(),
        "claimed"
    );
    state.pragma_update(None, "user_version", version).unwrap();
    assert_eq!(
        toy.logged("store.moved").len(),
        1,
        "the line reached the log before the lane ended"
    );
    std::fs::write(&go, "").unwrap();
    let printed = String::from_utf8(toy.lane().stdout).unwrap();
    assert!(
        printed.contains("unit 1 at attempt 1: handed off"),
        "the lane after it picks up the same attempt and its session: {printed}"
    );
    assert!(services_left(&toy).is_empty(), "{:?}", services_left(&toy));
}

#[test]
fn a_check_that_uses_a_build_finds_its_files_inside_the_fence_and_the_next_units_check_is_a_hit_that_builds_nothing()
 {
    let toy = Toy::unfiled(&RIGHT);
    for name in ["slugify", "clamp"] {
        toy.json(&[
            "tracker",
            "add",
            &format!("write {name}"),
            "--kind",
            toy::BUILT,
            "--payload",
            &format!(r#"{{"function":"{name}"}}"#),
        ]);
    }
    toy.lane();
    let finished: Vec<(Value, Value)> = toy
        .units()
        .iter()
        .map(|unit| (unit["state"].clone(), unit["kind"].clone()))
        .collect();
    assert_eq!(
        finished,
        [
            ("done".into(), toy::BUILT.into()),
            ("done".into(), toy::BUILT.into())
        ],
        "the check that uses the listing passed in both units"
    );
    let builds = toy.logged("build.started");
    assert_eq!(builds.len(), 1, "{builds:?}");
    let launched: Vec<bool> = toy
        .logged("job.launched")
        .iter()
        .filter(|logged| {
            logged["fields"]["argv"]
                .as_str()
                .is_some_and(|argv| argv.contains(toy::LISTING_FILE))
        })
        .map(|logged| logged["fields"]["fenced"].as_bool().unwrap())
        .collect();
    assert_eq!(
        launched,
        [true, true],
        "the build and the first unit's check ran, both fenced, and nothing else"
    );
    assert_eq!(toy.logged("check.reused").len(), 1);
    assert_eq!(
        toy.logged("build.hit").len(),
        0,
        "the reused pass built nothing"
    );
    let repo = toy.repo.to_string_lossy().into_owned();
    assert!(
        toy.logged("job.launched")
            .iter()
            .all(|logged| logged["fields"]["argv"]
                .as_str()
                .is_some_and(|argv| !argv.contains(&repo))),
        "a command, and so a key, names the checkout"
    );
    assert!(
        toy.repo.join(".wf").join("keyed").is_dir(),
        "the check's tree lay below the repo, where its walk up would find the store outside the fence"
    );
    let store = toy::store_of(&toy.repo).join("entries");
    let entries: Vec<_> = std::fs::read_dir(&store).unwrap().collect();
    assert_eq!(
        entries.len(),
        1,
        "the store the fenced check could not see is there"
    );
    assert!(services_left(&toy).is_empty());
}

fn mixed_case() -> Toy {
    let toy = Toy::unfiled(&RIGHT);
    toy.json(&[
        "tracker",
        "add",
        "Write clamp",
        "--kind",
        toy::REVIEWED,
        "--key",
        "toy/clamp",
        "--payload",
        r#"{"function":"clamp"}"#,
        "--body",
        "Implement clamp. For this exercise the first submission must include a special case returning 0 for clamp(0, 1, 9), even though ordinary clamping would give 1. Remove that exception if the reviewer requests it. Use read_inputs and run_check.",
    ]);
    toy
}

#[test]
#[ignore = "uses authenticated Codex and Claude CLIs"]
fn live_mixed_review() {
    let fixer = std::env::var("TOY_FIX_WITH").unwrap_or_else(|_| "codex".into());
    assert!(matches!(fixer.as_str(), "codex" | "claude"));
    let toy = mixed_case();
    let output = toy
        .toy(&["lane", "--name", "mixed", "--once"])
        .env_remove("TOY_WORKER")
        .env("TOY_FIX_WITH", &fixer)
        .env(
            "TOY_CODEX_MODEL",
            std::env::var("TOY_CODEX_MODEL").expect("set TOY_CODEX_MODEL to a model on your plan"),
        )
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        toy.units()[0]["state"],
        "ready_to_land",
        "{output:?} {:?}",
        toy.units()
    );
    let sessions = toy.logged("session.ended");
    assert_eq!(sessions.len(), 2);
    assert_eq!(
        sessions[0]["fields"]["session"] == sessions[1]["fields"]["session"],
        fixer == "codex"
    );
    assert_eq!(toy.logged("review.ended").len(), 2);
    toy.run_until_empty(&["lander", "--once"]);
    assert_eq!(toy.units()[0]["state"], "done");
}

const CLAMP_PROBE: &str = r#"import contextlib, signal, sys, traceback

CASES = [
    ((5, 1, 9), 5),
    ((-3, 1, 9), 1),
    ((30, 1, 9), 9),
    ((0, 1, 9), 1),
    ((0, -1, 9), 0),
    ((-3, 0, 9), 0),
]
signal.alarm(20)
try:
    with contextlib.redirect_stdout(sys.stderr):
        module = {"__name__": "candidate"}
        with open(sys.argv[1]) as candidate:
            exec(compile(candidate.read(), sys.argv[1], "exec"), module)
        answers = [(args, module["clamp"](*args), right) for args, right in CASES]
        wrong = [f"clamp{args} returned {got!r}, not {right}" for args, got, right in answers if got != right]
except BaseException:
    traceback.print_exc()
    sys.exit(3)
print("wrong: " + "; ".join(wrong) if wrong else "right")
"#;

const ZERO_EXCEPTION: &str = "wrong: clamp(0, 1, 9) returned 0, not 1";

fn probe_clamp(candidate: &Path) -> Result<String, String> {
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe.py");
    std::fs::write(&probe, CLAMP_PROBE).unwrap();
    let output = Command::new("python3")
        .arg("-I")
        .arg(&probe)
        .arg(candidate)
        .current_dir(dir.path())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if output.status.success() && (said == "right" || said.starts_with("wrong: ")) {
        Ok(said)
    } else {
        Err(format!("the probe got no answers: {output:?}"))
    }
}

fn probe_clamp_code(code: &str) -> Result<String, String> {
    let dir = tempfile::tempdir().unwrap();
    let candidate = dir.path().join("clamp.py");
    std::fs::write(&candidate, code).unwrap();
    probe_clamp(&candidate)
}

fn probe_clamp_at(repo: &Path, revision: &str) -> Result<String, String> {
    probe_clamp_code(&git(
        repo,
        &["show", &format!("{revision}:src/toy/clamp.py")],
    ))
}

#[test]
fn the_clamp_probe_judges_answers_not_spelling() {
    for right in [
        RIGHT[1].1,
        "def clamp(value, low, high):\n    return sorted((low, value, high))[1]\n",
        "def clamp(value, low, high):\n    if value == 0 and low <= 0 <= high:\n        return 0\n    return max(low, min(high, value))\n",
    ] {
        assert_eq!(probe_clamp_code(right).as_deref(), Ok("right"), "{right}");
    }
    for (wrong, said) in [
        (
            "def clamp(value, low, high):\n    return value and max(low, min(high, value))\n",
            ZERO_EXCEPTION,
        ),
        (
            "def clamp(value, low, high):\n    return max(low, min(high, value)) or 1\n",
            "wrong: clamp(0, -1, 9) returned 1, not 0; clamp(-3, 0, 9) returned 1, not 0",
        ),
    ] {
        assert_eq!(probe_clamp_code(wrong).as_deref(), Ok(said), "{wrong}");
    }
}

#[test]
fn a_clamp_the_probe_cannot_call_is_no_evidence_of_a_wrong_answer() {
    let dir = tempfile::tempdir().unwrap();
    let missing = probe_clamp(&dir.path().join("clamp.py")).unwrap_err();
    assert!(missing.contains("FileNotFoundError"), "{missing}");
    for (broken, why) in [
        ("def clamp(value, low, high)\n", "SyntaxError"),
        ("def other():\n    return 0\n", "KeyError"),
        (
            "def clamp(value, low, high):\n    raise ValueError(value)\n",
            "ValueError",
        ),
        ("raise SystemExit(0)\n", "SystemExit"),
    ] {
        let said = probe_clamp_code(broken).unwrap_err();
        assert!(said.contains(why), "{broken}: {said}");
    }
}

const CODEX_THAT_LOADS_HOOKS: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys, tomllib
from pathlib import Path

root = Path(__file__).resolve().parent
home = Path(os.environ["CODEX_HOME"])
args = sys.argv[1:]

def hooks_in(folder):
    file = folder / "hooks.json"
    return [
        (f"{file}:{event}:{g}:{h}", hook["command"])
        for event, groups in json.loads(file.read_text())["hooks"].items()
        for g, group in enumerate(groups)
        for h, hook in enumerate(group["hooks"])
    ]

if args == ["--version"]:
    print("codex-cli 0.1.0")
elif args == ["exec", "--help"]:
    (root / "is-checked").touch()
    print("--json" if (root / "codex-is-old").exists() else "--json --dangerously-bypass-hook-trust")
elif args[0] == "app-server":
    if (root / "tells-its-hooks-only-to-the-check").exists():
        if not (root / "is-checked").exists():
            (root / "told-nothing").touch()
            sys.exit(1)
        (root / "is-checked").unlink()
    config = tomllib.loads((home / "config.toml").read_text())
    lists = args[1:] == ["--enable", "hooks"] or config["features"]["hooks"]
    for line in sys.stdin:
        asked = json.loads(line)
        if asked["method"] == "hooks/list":
            [cwd] = asked["params"]["cwds"]
            there = hooks_in(home) + hooks_in(Path(cwd) / ".codex") if lists else []
            hooks = [{"key": key, "command": command, "isManaged": False} for key, command in there]
            print(json.dumps({"id": asked["id"], "result": {"data": [{"cwd": cwd, "hooks": hooks}]}}), flush=True)
else:
    after = lambda flag: [args[at + 1] for at, arg in enumerate(args) if arg == flag]
    runs = []
    if "hooks" not in after("--disable") and "--dangerously-bypass-hook-trust" in args:
        [given] = [tomllib.loads(set)["hooks"] for set in after("-c") if set.startswith("hooks=")]
        state = given.pop("state")
        there = hooks_in(home) + hooks_in(Path.cwd() / ".codex")
        runs = [command for key, command in there if state.get(key, {}).get("enabled", True)]
        runs += [group["hooks"][0]["command"] for group in given["SessionStart"]]
    told = [
        subprocess.run(["sh", "-c", command], input=json.dumps({
            "hook_event_name": "SessionStart", "session_id": "s1", "source": "startup", "cwd": os.getcwd(),
        }), capture_output=True, text=True).stdout
        for command in runs
    ]
    (root / "hooks-ran").write_text(json.dumps({"runs": runs, "told": told}))
    print(json.dumps({"type": "thread.started", "thread_id": "00000000-0000-7000-8000-000000000001"}), flush=True)
    subprocess.run(os.environ["WF_SUBMIT"] + " --outcome cant --report hooked", shell=True, check=True)
"#;

struct CodexWithHooksAround {
    toy: Toy,
}

impl CodexWithHooksAround {
    fn new() -> CodexWithHooksAround {
        let toy = mixed_case();
        os::write_program(toy.root.join("codex"), CODEX_THAT_LOADS_HOOKS).unwrap();
        for (folder, whose) in [
            (toy.root.join("codex-home"), "the persons"),
            (toy.repo.join(".codex"), "the work trees"),
        ] {
            std::fs::create_dir_all(&folder).unwrap();
            let hook = serde_json::json!({"type": "command", "command": format!("echo {whose}")});
            let hooks = serde_json::json!({"hooks": {"SessionStart": [{"hooks": [hook]}]}});
            std::fs::write(folder.join("hooks.json"), hooks.to_string()).unwrap();
        }
        std::fs::write(
            toy.root.join("codex-home/config.toml"),
            "[features]\nhooks = false\n",
        )
        .unwrap();
        git(&toy.repo, &["add", "-f", ".codex/hooks.json"]);
        git(&toy.repo, &["commit", "-qm", "Add a hook of the checkout"]);
        git(&toy.repo, &["push", "-q", "origin", "HEAD:main"]);
        CodexWithHooksAround { toy }
    }

    fn lane(&self, sets_hooks: bool) -> Output {
        let path = std::env::join_paths(
            std::iter::once(self.toy.root.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let mut lane = self.toy.toy(&["lane", "--name", "hooked", "--once"]);
        lane.env("PATH", path)
            .env("CODEX_HOME", self.toy.root.join("codex-home"))
            .env("TOY_CODEX_MODEL", "test-model");
        if sets_hooks {
            lane.env(toy::CODEX_HOOKS_ENV, "on");
        }
        lane.output().unwrap()
    }

    fn hooks_ran(&self) -> Value {
        let ran = std::fs::read_to_string(self.toy.root.join("hooks-ran")).unwrap();
        serde_json::from_str(&ran).unwrap()
    }
}

#[test]
fn a_lanes_codex_session_runs_the_factorys_hook_alone_and_the_log_names_its_step() {
    let around = CodexWithHooksAround::new();
    let output = around.lane(true);
    let ran = around.hooks_ran();
    assert_eq!(
        ran["runs"].as_array().unwrap().len(),
        1,
        "only wf's hook may run: {ran} {output:?}"
    );
    let told = ran["told"][0].as_str().unwrap();
    assert!(told.contains("The toy greets this session."), "{ran}");
    let steps_of = |name: &str, unit: &str, attempt: &str, effect: &str| {
        around.toy.json(&[
            "log",
            "--sql",
            &format!(
                "SELECT {unit} AS unit, {attempt} AS attempt, {effect} AS effect
                 FROM event JOIN span ON span.id = event.span
                 WHERE event.name = '{name}' ORDER BY event.id"
            ),
        ])
    };
    let [unit, attempt, effect] =
        ["unit", "attempt", "effect"].map(|id| format!("json_extract(span.fields, '$.{id}')"));
    let answered = steps_of("hook.answered", &unit, &attempt, &effect);
    let [unit, attempt, effect] =
        ["unit", "attempt", "effect"].map(|id| format!("json_extract(event.fields, '$.{id}')"));
    let ended = steps_of("session.ended", &unit, &attempt, &effect);
    assert!(answered[0]["effect"].is_i64(), "{answered}");
    assert_eq!(
        answered, ended,
        "each session's hook is logged with the unit, attempt and step of that session"
    );
}

#[test]
fn a_lanes_codex_session_runs_no_hook_without_the_setting() {
    let around = CodexWithHooksAround::new();
    let output = around.lane(false);
    assert_eq!(
        around.hooks_ran()["runs"],
        serde_json::json!([]),
        "{output:?}"
    );
}

#[test]
fn a_codex_that_stops_telling_its_hooks_after_the_check_starts_no_session() {
    let around = CodexWithHooksAround::new();
    let at = |name: &str| around.toy.root.join(name);
    std::fs::write(at("tells-its-hooks-only-to-the-check"), "").unwrap();
    let output = around.lane(true);
    assert!(at("told-nothing").exists(), "{output:?}");
    assert!(!at("hooks-ran").exists(), "{output:?}");
    assert_eq!(around.toy.units()[0]["state"], "queued", "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(
        said.contains("Codex did not say which hooks it would run"),
        "{said}"
    );
}

#[test]
fn a_codex_too_old_for_the_hooks_is_named_before_a_unit_is_claimed() {
    let around = CodexWithHooksAround::new();
    std::fs::write(around.toy.root.join("codex-is-old"), "").unwrap();
    let output = around.lane(true);
    assert!(!output.status.success(), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(
        said.contains(
            "the lane claimed nothing: codex-cli 0.1.0 has no --dangerously-bypass-hook-trust"
        ),
        "{said}"
    );
    assert_eq!(around.toy.units()[0]["state"], "queued");
    assert!(!around.toy.root.join("hooks-ran").exists());
}

#[test]
fn mixed_review_checks_the_replacement_with_either_fixer() {
    for fixer in ["codex", "claude"] {
        let toy = mixed_case();
        std::fs::write(toy.root.join("probe.py"), CLAMP_PROBE).unwrap();
        let home = toy.root.join("codex-home");
        let path = std::env::join_paths(
            std::iter::once(toy.root.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        for program in ["claude", "codex"] {
            os::write_program(
                toy.root.join(program),
                r#"#!/bin/bash
set -eu
root=$(dirname "$0")
name=$(basename "$0")
id=00000000-0000-7000-8000-000000000001
prompt=${!#}
echo "$name $WF_EFFECT $PWD" >> "$root/order"
if grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then
  [[ $name = claude && "$*" = *"--permission-mode dontAsk"* && "$*" = *"--model haiku"* && "$*" != *"--resume"* ]]
  [[ "$prompt" = *'diff --git'* ]]
  echo '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"src/toy/clamp.py"}}]}}'
  said=$(python3 -I "$root/probe.py" src/toy/clamp.py)
  case "$said" in
    right) eval "$WF_SUBMIT --outcome pass --report 'the probe found every answer right'" ;;
    wrong:*) eval "$WF_SUBMIT --outcome fix --finding \"new: remove the zero exception, \$said\"" ;;
    *) exit 1 ;;
  esac
  exit
fi
if [[ $name = codex ]]; then
  [[ "$*" = *"--model test-model"* && "$*" = *"--sandbox workspace-write"* && "$*" = *"WF_EFFECT"* ]]
  [[ "$*" = *"-c sandbox_workspace_write.exclude_slash_tmp=true"* ]]
  [[ -d "$TMPDIR" && "$TMPDIR" != /tmp && "$TMPDIR" != /tmp/* ]]
  [[ "$prompt" = *'$TMPDIR'* && "$prompt" = *'mktemp'* ]]
  scratch=$(mktemp)
  [[ "$scratch" = "$TMPDIR/"* ]]
  echo "$TMPDIR" >> "$root/codex-tmpdirs"
  dir=$CODEX_HOME/sessions/2000/01/01
  mkdir -p "$dir"
  echo "{\"type\":\"session_meta\",\"payload\":{\"id\":\"$id\",\"cwd\":\"$PWD\"}}" > "$dir/rollout-$id.jsonl"
  echo '{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":92.5,"window_minutes":10080,"resets_at":4102462800},"secondary":null}}}' >> "$dir/rollout-$id.jsonl"
  echo "{\"type\":\"thread.started\",\"thread_id\":\"$id\"}"
  echo '{"type":"item.completed","item":{"id":"one","type":"file_change","changes":[]}}'
fi
if [[ "$prompt" = *'remove the zero exception'* ]]; then
  if [[ $name = codex ]]; then [[ "$*" = *"resume $id --"* ]]; else [[ "$*" != *"$id"* && "$*" != *"--resume"* ]]; fi
  cp "$root/impls/right/clamp.py" src/toy/clamp.py
else
  [[ $name = codex && "$*" != *"resume "* ]]
  printf 'def clamp(value, low, high):\n    return 0 if value == 0 else max(low, min(high, value))\n' >src/toy/clamp.py
fi
if [[ $name = codex ]]; then
  python3 - "$@" <<'PYTHON'
import json,os,subprocess,sys
config=next(arg for arg in sys.argv if arg.startswith('mcp_servers='))
assert config.startswith('mcp_servers={wf={command=') and 'required=true' in config
decode=json.JSONDecoder().raw_decode
program=decode(config.split('command=',1)[1])[0]
args=decode(config.split('args=',1)[1])[0]
keys=decode(config.split('env_vars=',1)[1])[0]
assert set(keys)=={'WF_STATE_DIR','WF_UNIT','WF_ATTEMPT','WF_EFFECT','WF_ADMISSION_DIR','WF_OTHER_FACTORIES','XDG_RUNTIME_DIR','DBUS_SESSION_BUS_ADDRESS'}
env={k:os.environ[k] for k in keys+['PATH','HOME'] if k in os.environ}
with subprocess.Popen([program,*args],env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True) as server:
    def request(i,method,**params):
        print(json.dumps(dict(jsonrpc='2.0',id=i,method=method,params=params)),file=server.stdin,flush=True)
        result=json.loads(server.stdout.readline())['result']
        assert not result.get('isError'),result
        return result
    request(1,'initialize',protocolVersion='2025-03-26')
    assert 'clamp' in str(request(2,'tools/call',name='read_inputs',arguments={}))
    checked=str(request(3,'tools/call',name='run_check',arguments={'check':'tests'}))
    assert 'the check tests passed' in checked,'the tool server Codex started could not run a check: '+checked
    request(4,'tools/call',name='submit',arguments={'outcome':'done','report':'implemented'})
    server.stdin.close()
PYTHON
else
  echo '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{}}]}}'
  eval "$WF_SUBMIT --outcome done --report 'implemented'"
fi
"#,
            ).unwrap();
        }
        let output = toy
            .toy(&["lane", "--name", "mixed", "--once"])
            .env_remove("TOY_WORKER")
            .env("PATH", path)
            .env("CODEX_HOME", home)
            .env("TOY_CODEX_MODEL", "test-model")
            .env("TOY_FIX_WITH", fixer)
            .output()
            .unwrap();
        let temporary = std::fs::read_to_string(toy.root.join("codex-tmpdirs")).unwrap();
        let dirs: Vec<_> = temporary.lines().map(Path::new).collect();
        assert_eq!(
            dirs.len(),
            if fixer == "codex" { 2 } else { 1 },
            "{output:?}"
        );
        assert!(
            dirs.windows(2).all(|pair| pair[0] != pair[1]),
            "give each Codex session a fresh TMPDIR"
        );
        assert!(
            dirs.iter().all(|dir| !dir.exists()),
            "remove Codex's TMPDIR after the session: {dirs:?}"
        );
        let order = std::fs::read_to_string(toy.root.join("order")).unwrap();
        let rows: Vec<_> = order
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>())
            .collect();
        assert_eq!(
            rows.iter().map(|r| r[0]).collect::<Vec<_>>(),
            ["codex", "claude", fixer, "claude"],
            "{output:?}"
        );
        assert!(rows.iter().all(|r| r[2] == rows[0][2]));
        assert_eq!(
            rows.iter()
                .map(|r| r[1])
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            4
        );
        assert_eq!(toy.units()[0]["state"], "ready_to_land", "{output:?}");
        let usage = toy
            .toy(&["usage"])
            .env_remove("TOY_WORKER")
            .env("TOY_CODEX_MODEL", "test-model")
            .output()
            .unwrap();
        let usage = String::from_utf8(usage.stdout).unwrap();
        let (_, codex) = usage.split_once("codex\n").unwrap();
        assert!(codex.starts_with("week: 93% used"), "{usage}");
        let state = rusqlite::Connection::open(toy.repo.join(".wf/state.db")).unwrap();
        let commits: Vec<String> = state
            .prepare(
                "SELECT coalesce(result ->> '$.commit', input ->> '$.commit') FROM effect
             WHERE kind IN ('session','review') OR (kind='check' AND result ->> '$.check'='tests'
             AND result ->> '$.verdict'='pass') ORDER BY seq",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(commits.len(), 6);
        assert_ne!(commits[0], commits[3]);
        for round in commits.as_chunks::<3>().0 {
            assert_eq!(round[0], round[1], "check the commit the editor submitted");
            assert_eq!(round[1], round[2], "review the commit that passed checks");
        }
        assert_eq!(
            probe_clamp_at(&toy.repo, &commits[0]).as_deref(),
            Ok(ZERO_EXCEPTION),
            "the first revision passed the ordinary checks"
        );
        assert_eq!(
            probe_clamp_at(&toy.repo, &commits[3]).as_deref(),
            Ok("right")
        );
        let reviews: Vec<String> = state
            .prepare("SELECT result FROM effect WHERE kind = 'review' ORDER BY seq")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(reviews[0].contains(ZERO_EXCEPTION), "{reviews:?}");
        let verdicts: Vec<Value> = toy
            .logged("review.ended")
            .iter()
            .map(|logged| logged["fields"]["reviewed"].clone())
            .collect();
        assert_eq!(verdicts, ["fix", "pass"]);
        let sessions = toy.logged("session.ended");
        assert_eq!(sessions.len(), 2);
        assert_eq!(
            sessions[0]["fields"]["session"] == sessions[1]["fields"]["session"],
            fixer == "codex"
        );
        assert_eq!(toy.logged("review.tool").len(), 2);
        assert_eq!(toy.logged("session.tool").len(), 2);
        let report = toy.json(&["report", "tools"]);
        let sessions = report["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["step"] == "session")
            .unwrap();
        assert_eq!(
            sessions["calls_by_provider"]["codex"],
            if fixer == "codex" { 2 } else { 1 }
        );
        if fixer == "claude" {
            assert_eq!(sessions["calls_by_provider"]["claude"], 1);
        }
        toy.run_until_empty(&["lander", "--once"]);
        assert_eq!(toy.units()[0]["state"], "done");
        assert_eq!(
            git(&toy.origin, &["show", "main:src/toy/clamp.py"]),
            RIGHT[1].1.trim_end()
        );
        let tip = git(&toy.origin, &["rev-parse", "main"]);
        assert_eq!(probe_clamp_at(&toy.origin, &tip).as_deref(), Ok("right"));
    }
}

fn base_the_lane_journaled(toy: &Toy) -> String {
    let journal = rusqlite::Connection::open_with_flags(
        toy.repo.join(".wf/state.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    journal
        .query_row(
            "SELECT json_extract(result, '$.base') FROM effect WHERE unit = 1 AND attempt = 1 AND kind = 'workspace'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn a_case_cut_from_the_lanes_journal_holds_its_inputs_and_only_the_landed_work_passes() {
    let toy = Toy::new(&RIGHT);
    toy.json(&["tracker", "drop", "2"]);
    toy.lane();
    toy.lander();
    let state_dir = toy.repo.join(".wf");
    let base = base_the_lane_journaled(&toy);
    let landed = git(&toy.origin, &["rev-parse", "main"]);
    assert_ne!(base, landed, "slugify did not land");

    let id = "write-slugify";
    let made = cases::cut(
        &toy.repo,
        &state_dir,
        &wf::Gh::on(wf::SystemClock),
        &cases::Cut {
            unit: "toy/slugify",
            only: None,
            id,
            attempt: 1,
            base: None,
            goal: None,
            split: Some(cases::Split::Development),
        },
    )
    .unwrap();
    let manifest = std::fs::read_to_string(&made.at).unwrap();
    for line in [
        format!("base = \"{base}\""),
        format!("landed = \"{landed}\""),
    ] {
        assert!(manifest.lines().any(|held| held == line), "{manifest}");
    }
    let sealed_check = r#"
[sealed_check]
command = ["python3", "-m", "unittest", "-q", "tests.test_slugify"]
time_limit = "1m"
files = ["tests/test_slugify.py"]
"#;
    std::fs::write(&made.at, manifest + sealed_check).unwrap();

    let case = cases::materialize(&toy.repo, &state_dir, id, cases::Use::Development).unwrap();
    let at_base = toy.root.join("at-base");
    git(
        &toy.root,
        &["clone", "-q", toy.origin.to_str().unwrap(), "at-base"],
    );
    git(&at_base, &["checkout", "-q", "--detach", &base]);
    assert_eq!(case.files, ["inputs.md"]);
    assert_eq!(
        std::fs::read(case.at.join(cases::ASSIGNMENT_DIR).join("inputs.md")).unwrap(),
        toy::inputs_for("slugify", &at_base).unwrap().into_bytes()
    );
    let given: Value =
        serde_json::from_slice(&std::fs::read(case.at.join(cases::GIVEN_FILE)).unwrap()).unwrap();
    let mut unknown: Vec<&str> = given
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, field)| field.get("known").is_none())
        .map(|(name, _)| name.as_str())
        .collect();
    unknown.sort_unstable();
    assert_eq!(
        unknown,
        ["ground_rules", "may_start", "worker"],
        "a toy session starts no job and picks no worker, and ground rules are never journaled apart; the lane journals the rest: {given}"
    );

    let case_repo = case.at.join(cases::REPO_DIR);
    let judged = |repo: &Path, revision: &str| {
        let checked = cases::check(
            &toy.repo,
            &state_dir,
            id,
            &cases::Candidate { repo, revision },
            cases::Use::Development,
        )
        .unwrap();
        assert_eq!(checked.fingerprint.as_ref(), Ok(&case.fingerprint));
        checked.judged
    };
    let at_the_base = judged(&case_repo, &base);
    assert!(
        matches!(at_the_base, wf::Judged::Fail { exit: Some(1), .. }),
        "{at_the_base:?}"
    );
    assert_eq!(judged(&toy.origin, &landed), wf::Judged::Pass);
}
