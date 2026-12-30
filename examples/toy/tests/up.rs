#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::Value;
use test_services::command_in_world;
use test_services::{OwnedServices, own_services, until_the_digest_of_can_be_kept};

const WAIT: Duration = Duration::from_secs(120);
const LANES_POLL_MS: &str = "250";
const LANES_IDLE_MS: &str = "1000";
const POLL: Duration = Duration::from_millis(100);
const A_ROUND_OF_THE_KEEPER: Duration = Duration::from_secs(2);
const THE_LANDERS_SEAT: u32 = 0;

const RIGHT: &[(&str, &str)] = &[
    (
        "slugify",
        "import re\n\n\ndef slugify(text):\n    return \"-\".join(re.findall(r\"[a-z0-9]+\", text.lower()))\n",
    ),
    (
        "clamp",
        "def clamp(value, low, high):\n    return max(low, min(high, value))\n",
    ),
    (
        "chunks",
        "def chunks(items, size):\n    if size < 1:\n        raise ValueError(size)\n    return [items[at:at + size] for at in range(0, len(items), size)]\n",
    ),
];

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
    whole_reads_before_any_run: i64,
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

const LANDING_TESTS: &str = env!("CARGO_BIN_EXE_toy-landing-tests");
const WITHOUT_SYMBOLS: &str = "toy-without-symbols";

fn image_shared_by_the_tests(folder: &str, make: impl FnOnce(&Path)) -> PathBuf {
    let built = Path::new(env!("CARGO_BIN_EXE_toy"));
    let shared = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let bin = shared.join(folder);
    let made = bin.join("toy");
    let modified = |file: &Path| std::fs::metadata(file).and_then(|found| found.modified());
    let built_at = modified(built).unwrap();
    if !modified(&made).is_ok_and(|at| at == built_at) {
        std::fs::create_dir_all(&bin).unwrap();
        let partial = tempfile::tempdir_in(shared).unwrap();
        let image = partial.path().join("toy");
        make(&image);
        std::fs::File::open(&image)
            .and_then(|image| image.set_modified(built_at))
            .unwrap();
        std::fs::rename(&image, &made).unwrap();
    }
    until_the_digest_of_can_be_kept(&made).unwrap();
    made
}

fn toy_without_symbols() -> &'static Path {
    static STRIPPED: OnceLock<PathBuf> = OnceLock::new();
    STRIPPED.get_or_init(|| {
        image_shared_by_the_tests(WITHOUT_SYMBOLS, |stripped| {
            let strip = Command::new("strip")
                .arg("-o")
                .arg(stripped)
                .arg(env!("CARGO_BIN_EXE_toy"))
                .output()
                .unwrap();
            assert!(strip.status.success(), "{strip:?}");
            let landing_tests = stripped.with_file_name(toy::LANDING_TESTS_BIN);
            std::os::unix::fs::symlink(LANDING_TESTS, &landing_tests).unwrap();
            let beside = Path::new(env!("CARGO_TARGET_TMPDIR")).join(WITHOUT_SYMBOLS);
            std::fs::rename(&landing_tests, beside.join(toy::LANDING_TESTS_BIN)).unwrap();
        })
    })
}

fn another_build_of_toy() -> &'static Path {
    static ANOTHER: OnceLock<PathBuf> = OnceLock::new();
    ANOTHER.get_or_init(|| {
        image_shared_by_the_tests("toy-of-another-build", |another| {
            let mut image = std::fs::read(toy_without_symbols()).unwrap();
            image.extend_from_slice(b"another build");
            os::write_program(another, image).unwrap();
        })
    })
}

fn build_without_symbols() -> &'static os::Build {
    static BUILD: OnceLock<os::Build> = OnceLock::new();
    BUILD.get_or_init(|| os::Build::of_file(toy_without_symbols()).unwrap())
}

impl Kept {
    fn new(functions: &[&str]) -> Kept {
        let mut kept = Kept::with_no_copy_yet(functions);
        kept.has_the_runs_copy_already();
        kept
    }

    fn has_the_runs_copy_already(&mut self) {
        let copies = self.repo.join(".wf/run");
        std::fs::create_dir_all(&copies).unwrap();
        std::os::unix::fs::symlink(
            toy_without_symbols().parent().unwrap(),
            copies.join(build_without_symbols().hex()),
        )
        .unwrap();
        self.whole_reads_before_any_run = self.logged("build.hashed");
    }

    fn with_no_copy_yet(functions: &[&str]) -> Kept {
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
            exe: toy_without_symbols().to_path_buf(),
            scoped: false,
            whole_reads_before_any_run: 0,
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
        for (name, code) in RIGHT {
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
            exe: toy_without_symbols().to_path_buf(),
            scoped: true,
            whole_reads_before_any_run: 0,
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
        kept.has_the_runs_copy_already();
        kept
    }

    fn installed(functions: &[&str]) -> Kept {
        let mut kept = Kept::with_no_copy_yet(functions);
        kept.exe = kept.root.join("toy");
        kept.install(toy_without_symbols());
        kept
    }

    fn install(&self, image: &Path) {
        let partial = self.exe.with_file_name(".toy.partial");
        std::os::unix::fs::symlink(image, &partial).unwrap();
        std::fs::rename(&partial, &self.exe).unwrap();
    }

    fn store_tail(&self) -> String {
        let id: String = self.read("SELECT value FROM meta WHERE key = 'store_id'");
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
            .env(toy::POLL_MS_ENV, LANES_POLL_MS)
            .env(toy::IDLE_MS_ENV, LANES_IDLE_MS)
            .env("TOY_WORKER", self.root.join("worker.sh"))
            .env_remove(toy::REQUIRES_ENV)
            .env_remove(toy::KEEPER_PATH_ENV);
        if self.scoped {
            command.env(toy::SCOPES_ENV, "1");
        } else {
            command.env_remove(toy::SCOPES_ENV);
        }
        if self.exe != toy_without_symbols() {
            command.env(SET_BY_THE_CODE, LANDING_TESTS);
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

    fn json_with_path(&self, path: &str, args: &[&str]) -> Value {
        let mut command = self.toy(&["--json"]);
        let output = command.args(args).env("PATH", path).output().unwrap();
        assert!(output.status.success(), "toy {args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn puts_git_in(&self, folder: &Path, version: &str) {
        let inherited = std::env::var("PATH").unwrap();
        let partial = self.root.join("git.partial");
        let answers = format!(
            "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo git version {version}; exit; }}\nPATH='{inherited}' exec git \"$@\"\n"
        );
        os::write_program(&partial, answers).unwrap();
        std::fs::create_dir_all(folder).unwrap();
        std::fs::rename(&partial, folder.join("git")).unwrap();
    }

    fn status(&self) -> Value {
        self.json(&["status"])
    }

    fn lane_in_status(&self, lane: &str) -> Value {
        self.status()["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|line| line["lane"] == lane)
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn release(&self) {
        std::fs::remove_file(self.root.join("hold")).unwrap();
    }

    fn release_only(&self, name: &str) {
        std::fs::write(self.root.join(format!("release-{name}")), "").unwrap();
    }

    fn started(&self, name: &str) -> bool {
        self.root.join(format!("started-{name}")).exists()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn landed(&self) -> i64 {
        let commits = self.git(&["rev-list", "--count", "origin/main"]);
        commits.trim().parse().unwrap()
    }

    fn read<T: rusqlite::types::FromSql>(&self, query: &str) -> T {
        let db = rusqlite::Connection::open(self.repo.join(".wf").join("state.db")).unwrap();
        db.query_row(query, [], |row| row.get(0)).unwrap()
    }

    fn path_of(&self, programs: &[&str]) -> PathBuf {
        let bin = self.root.join(format!("only-{}", programs.join("-")));
        if bin.exists() {
            return bin;
        }
        std::fs::create_dir_all(&bin).unwrap();
        let inherited = std::env::var_os("PATH").unwrap();
        for program in programs {
            let found = std::env::split_paths(&inherited)
                .map(|dir| dir.join(program))
                .find(|path| path.exists())
                .unwrap();
            std::os::unix::fs::symlink(found, bin.join(program)).unwrap();
        }
        bin
    }

    fn sql(&self, query: &str) -> i64 {
        self.read(query)
    }

    fn journal(&self, change: &str) {
        let mut db = rusqlite::Connection::open(self.repo.join(".wf").join("state.db")).unwrap();
        db.busy_handler(Some(os::retry_while_busy)).unwrap();
        assert_eq!(db.execute(change, []).unwrap(), 1, "{change}");
    }

    fn on_build(&self, build: &Value) -> bool {
        let on: Option<String> = self.read("SELECT build FROM run ORDER BY id DESC LIMIT 1");
        on.is_some() && on.as_deref() == build.as_str()
    }

    fn closed(&self) -> bool {
        self.sql("SELECT count(*) FROM run WHERE ended_at IS NULL") == 0
    }

    fn session_job(&self) -> i64 {
        self.sql("SELECT id FROM job WHERE tag LIKE 't1.a1.s%' AND state = 'running'")
    }

    fn member(&self, seat: u32) -> Option<String> {
        self.read(&format!(
            "SELECT (SELECT name FROM job WHERE tag LIKE 'run%.m{seat}.n%' AND state = 'running' ORDER BY id DESC LIMIT 1)"
        ))
    }

    fn running_member(&self, seat: u32) -> String {
        self.member(seat)
            .unwrap_or_else(|| panic!("nothing runs in seat {seat}\n{}", self.outputs()))
    }

    fn started_again(&self, seat: u32, before: &str) -> bool {
        self.member(seat).is_some_and(|job| job != before)
    }

    fn output_of(&self, job: &str) -> String {
        let output: String = self.read(&format!(
            "SELECT json_extract(spec, '$.output') FROM job WHERE name = '{job}'"
        ));
        std::fs::read_to_string(output).unwrap()
    }

    fn logged(&self, event: &str) -> i64 {
        let mut log = rusqlite::Connection::open(self.repo.join(".wf").join("log.db")).unwrap();
        log.busy_handler(Some(os::retry_while_busy)).unwrap();
        log.query_row(
            "SELECT count(*) FROM event WHERE name = ?1",
            [event],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn started_all_without_reading_an_image_whole(&self) {
        assert!(self.logged("keeper.started") > 0, "{}", self.outputs());
        assert_eq!(
            (
                self.logged("build.hashed") - self.whole_reads_before_any_run,
                self.logged("up.copied")
            ),
            (0, 0),
            "each process that hashes its image of 100 MB takes half a second of processor time or more: let up find the copy that has_the_runs_copy_already makes, whose digest is kept"
        );
    }

    fn looks_since_it_said_claims_are_held(&self, lane: &str) -> i64 {
        let mut log = rusqlite::Connection::open(self.repo.join(".wf").join("log.db")).unwrap();
        log.busy_handler(Some(os::retry_while_busy)).unwrap();
        log.query_row(
            "SELECT count(*) FROM span WHERE name = 'lane' AND json_extract(fields, '$.holder') = ?1
             AND opened_at > (SELECT min(at) FROM event
               WHERE name = 'lane.claims_held' AND json_extract(fields, '$.holder') = ?1)",
            [lane],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn id_of(&self, function: &str) -> i64 {
        self.sql(&format!(
            "SELECT id FROM unit WHERE key LIKE '%/{function}'"
        ))
    }

    fn state_of(&self, unit: i64) -> String {
        self.read(&format!("SELECT state FROM unit WHERE id = {unit}"))
    }

    fn attempt_of(&self, unit: i64) -> i64 {
        self.sql(&format!("SELECT attempt FROM unit WHERE id = {unit}"))
    }

    fn is_done(&self, unit: i64) -> bool {
        self.state_of(unit) == "done"
    }

    fn sessions_of(&self, unit: i64) -> i64 {
        self.sql(&format!(
            "SELECT count(*) FROM effect WHERE unit = {unit} AND kind = 'session'"
        ))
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

fn environment_of(job: &str) -> String {
    let shown = Command::new("systemctl")
        .args(["--user", "show", "-p", "Environment"])
        .arg(format!("{job}.service"))
        .output()
        .unwrap();
    assert!(shown.status.success(), "{shown:?}");
    String::from_utf8(shown.stdout).unwrap()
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

fn works_its_first_session(kept: &Kept, first: &Value) {
    until(
        kept,
        "the session starts and is recorded as running",
        || {
            kept.started("slugify")
                && kept
                    .sql("SELECT count(*) FROM job WHERE tag LIKE 't1.a1.s%' AND state = 'running'")
                    == 1
        },
    );
    until(kept, "the keeper names its wf build on the run", || {
        kept.on_build(&first["build"])
    });
}

#[test]
fn an_open_run_gains_and_loses_lanes_leaves_down_one_that_keeps_dying_and_down_now_keeps_the_work()
{
    let kept = Kept::new(&["slugify"]);
    let first = kept.json(&["up", "--lanes", "1"]);
    assert_eq!(
        (&first["new"], &first["installed"]),
        (&true.into(), &"new".into()),
        "{first}"
    );
    works_its_first_session(&kept, &first);
    let working = kept.running_member(1);
    let changed = kept.json(&["up", "--lanes", "3"]);
    assert_eq!(
        (
            &changed["new"],
            &changed["installed"],
            &changed["run"]["lanes"]
        ),
        (&false.into(), &"unchanged".into(), &3.into()),
        "{changed}"
    );
    until(&kept, "lane-3 runs", || kept.member(3).is_some());

    let mut killed = String::new();
    for _ in 0..2 {
        until(&kept, "lane-2 runs", || kept.started_again(2, &killed));
        killed = kept.running_member(2);
        kill(&kept, &killed);
    }
    until(&kept, "lane-2 is left down", || {
        kept.sql("SELECT count(*) FROM lane_left_down WHERE lane = 2") == 1
    });
    let line = kept.lane_in_status("lane-2");
    assert_ne!(line["running"], true, "{line}");
    let why = line["left_down"].as_str().unwrap();
    assert!(why.contains("lane-2 died 2 times within"), "{why}");
    assert!(why.contains("signal 9"), "{why}");
    let human = kept.toy(&["status"]).output().unwrap();
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("left down: lane-2 died 2 times"), "{human}");

    kept.json(&["up", "--lanes", "1"]);
    until(&kept, "lane-3 stops", || kept.member(3).is_none());
    assert_eq!(kept.member(2), None);
    assert_eq!(kept.member(1).as_ref(), Some(&working));
    let line = kept.lane_in_status("lane-1");
    assert_eq!(line["unit"], 1, "lane-1 keeps its claim: {line}");

    std::fs::write(
        kept.repo.join(".wf/work/unit-1-a1/half-written.py"),
        "half of it",
    )
    .unwrap();
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());
    let kept_in_commits = kept.git(&["log", "--all", "--format=%s%n%b", "--name-only"]);
    assert!(
        kept_in_commits.contains("Work left by attempt 1")
            && kept_in_commits.contains("half-written.py"),
        "the session's work is kept in a commit: {kept_in_commits}"
    );
    assert_eq!(kept.state_of(1), "queued");
    assert_eq!(kept.attempt_of(1), 1);
    assert_eq!(
        kept.sql("SELECT count(*) FROM attempt_not_counted WHERE unit = 1 AND attempt = 1"),
        1
    );
    assert_eq!(
        kept.sql("SELECT count(*) FROM job WHERE tag LIKE 't1.a1.s%' AND state = 'stopped'"),
        1,
        "the session was stopped"
    );
    until(
        &kept,
        "the keeper starts once more after closing, so an up that came as it exited is kept",
        || {
            std::fs::read_to_string(kept.repo.join(".wf").join("keeper.out"))
                .unwrap_or_default()
                .contains("kept=NoRun")
        },
    );
    let keeper = first["keeper"].as_str().unwrap();
    let file = runtime_service_dir().join(format!("{keeper}.service"));
    assert!(file.exists());
    let enabled = runtime_service_dir()
        .join("default.target.wants")
        .join(format!("{keeper}.service"));
    assert!(
        std::fs::symlink_metadata(&enabled).is_err(),
        "a keeper with no open run does not start at the next login"
    );
    kept.started_all_without_reading_an_image_whole();
}

#[test]
fn a_refused_first_up_leaves_no_copy_for_a_keeper_that_never_starts() {
    let kept = Kept::with_no_copy_yet(&["slugify"]);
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
    assert_eq!(kept.state_of(1), "queued", "a refused up claims no unit");

    os::write_program(&fake, std::fs::read(&fake).unwrap()).unwrap();
    let previewed = requiring(
        &with_bin,
        None,
        &["--json", "up", "--lanes", "1", "--dry-run"],
    );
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
}

const PROGRAMS_OF_THE_TOY: [&str; 7] = [
    "bash",
    "env",
    "git",
    "python3",
    "sh",
    "systemctl",
    "systemd-run",
];

#[test]
fn a_lane_by_hand_and_up_refuse_without_the_workers_program_or_a_git_new_enough_for_lanes_and_claim_nothing()
 {
    let kept = Kept::new(&["slugify"]);
    let bin = kept.path_of(&PROGRAMS_OF_THE_TOY);
    let on_that_path = |args: &[&str]| {
        let mut command = kept.toy(args);
        command.env("PATH", &bin).env_remove("TOY_WORKER");
        command
    };
    for (args, did_nothing) in [
        (
            &["lane", "--name", "a", "--until-empty"][..],
            "the lane claimed nothing",
        ),
        (&["up", "--dry-run"], "up started nothing"),
    ] {
        let refused = on_that_path(args).output().unwrap();
        assert!(!refused.status.success(), "{args:?}: {refused:?}");
        let said = String::from_utf8_lossy(&refused.stderr);
        for part in [did_nothing, "requires claude", &bin.display().to_string()] {
            assert!(said.contains(part), "{args:?}: {part}: {said}");
        }
        assert!(!said.contains("requires python3"), "{args:?}: {said}");
    }

    let inherited = std::env::var("PATH").unwrap();
    let old_git = kept.root.join("old-git");
    kept.puts_git_in(&old_git, "2.34.1");
    let old_first = format!("{}:{inherited}", old_git.display());
    let by_hand = ["lane", "--name", "a", "--once"];
    let up = ["up", "--lanes", "1"];
    let refused_on = |args: &[&str], own_path: &str, keeper_path: Option<&str>| {
        let mut command = kept.toy(args);
        command
            .env("PATH", own_path)
            .envs(keeper_path.map(|path| (toy::KEEPER_PATH_ENV, path)));
        let refused = command.output().unwrap();
        assert!(!refused.status.success(), "{args:?}: {refused:?}");
        String::from_utf8(refused.stderr).unwrap()
    };
    for (args, own_path, keeper_path, did_nothing) in [
        (&by_hand[..], &old_first, None, "the lane claimed nothing"),
        (
            &by_hand,
            &old_first,
            Some(&*inherited),
            "the lane claimed nothing",
        ),
        (&up, &old_first, None, "up started nothing"),
        (&up, &inherited, Some(&*old_first), "up started nothing"),
    ] {
        let said = refused_on(args, own_path, keeper_path);
        for part in [
            did_nothing,
            "git is 2.34.1",
            "need git 2.40 or newer",
            "Setup, trust and checks work without it",
        ] {
            assert!(said.contains(part), "{args:?}: {part}: {said}");
        }
    }
    let for_its_worker = {
        let mut command = kept.toy(&by_hand);
        command
            .env(toy::KEEPER_PATH_ENV, &old_first)
            .env(toy::REQUIRES_ENV, "no-such-program");
        String::from_utf8(command.output().unwrap().stderr).unwrap()
    };
    assert!(
        for_its_worker.contains("requires no-such-program") && !for_its_worker.contains("git is"),
        "a lane by hand runs the git on its own PATH: {for_its_worker}"
    );
    assert!(kept.closed(), "a refused up opens no run");
    assert_eq!(
        (kept.state_of(1).as_str(), kept.attempt_of(1)),
        ("queued", 0)
    );

    kept.journal(
        "INSERT INTO run (started_at, upped_at, lanes, grace_ms, until) VALUES (0, 0, 1, 0, 1)",
    );
    let of_the_run = on_that_path(&["lane", "--name", "lane-1", "--run", "1"])
        .output()
        .unwrap();
    assert!(
        of_the_run.status.success(),
        "a lane the keeper starts is not refused: {of_the_run:?}"
    );
}

#[test]
fn up_lane_and_lander_refuse_without_the_branch_they_land_on_and_start_while_nobody_can_tell() {
    const COMMANDS: [(&[&str], &str); 4] = [
        (&["up", "--lanes", "1", "--dry-run"], "up started nothing"),
        (&["up", "--lanes", "1"], "up started nothing"),
        (
            &["lane", "--name", "a", "--once"],
            "the lane claimed nothing",
        ),
        (&["lander", "--once"], "the lander landed nothing"),
    ];
    let kept = Kept::new(&["slugify"]);
    let git = |args: &[&str]| {
        let ran = Command::new("git")
            .args(args)
            .current_dir(&kept.repo)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    };
    let all_refuse = |parts: &[&str]| {
        for (args, did_nothing) in COMMANDS {
            let refused = kept.toy(args).output().unwrap();
            assert!(!refused.status.success(), "{args:?}: {refused:?}");
            let said = String::from_utf8_lossy(&refused.stderr);
            for part in parts.iter().chain([&did_nothing]) {
                assert!(said.contains(part), "{args:?}: {part}: {said}");
            }
        }
        assert!(kept.closed(), "a refused up opens no run");
        assert_eq!(
            (kept.state_of(1).as_str(), kept.attempt_of(1)),
            ("queued", 0)
        );
    };

    git(&["init", "-q", "--bare", "-b", "master", "../other.git"]);
    git(&["remote", "set-url", "origin", "../other.git"]);
    all_refuse(&[
        "origin is empty",
        "Push the branch first",
        "HEAD:refs/heads/main",
    ]);
    git(&["push", "-q", "origin", "main:master", "main:a-feature"]);
    all_refuse(&[
        "has no branch main",
        "It has master, a-feature.",
        ".remote(REMOTE, BRANCH)",
    ]);
    git(&["remote", "remove", "origin"]);
    all_refuse(&["remote add origin URL", ".remote(REMOTE, BRANCH)"]);

    git(&["remote", "add", "origin", "../unreachable.git"]);
    git(&["update-ref", "refs/remotes/origin/main", "main"]);
    for args in [
        &["up", "--lanes", "1", "--dry-run"][..],
        &["lane", "--name", "a", "--once", "--only", "unused"],
        &["lander", "--once"],
    ] {
        let started = kept.toy(args).output().unwrap();
        assert!(started.status.success(), "{args:?}: {started:?}");
    }
}

#[test]
fn a_named_workers_missing_program_refuses_nothing_and_a_missing_python3_does() {
    let kept = Kept::new(&["slugify"]);
    let with_a_named_worker = |programs: &[&str], args: &[&str]| {
        kept.toy(args)
            .env("PATH", kept.path_of(programs))
            .env(toy::IMPLEMENTER_ENV, "no-such-implementer")
            .output()
            .unwrap()
    };
    let lane = ["lane", "--name", "a", "--once", "--only", "unused"];
    for args in [&lane[..], &["up", "--lanes", "1", "--dry-run"]] {
        let output = with_a_named_worker(&PROGRAMS_OF_THE_TOY, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        let refused = with_a_named_worker(&["git", "sh", "systemctl"], args);
        assert!(!refused.status.success(), "{args:?}: {refused:?}");
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(said.contains("requires python3"), "{args:?}: {said}");
    }
}

#[test]
fn a_factory_that_never_asks_github_starts_with_no_gh_on_its_path() {
    let kept = Kept::new(&["slugify"]);
    let bin = kept.path_of(&PROGRAMS_OF_THE_TOY);
    for args in [
        &["up", "--lanes", "1", "--dry-run"][..],
        &["up", "--lanes", "1"],
    ] {
        let output = kept.toy(args).env("PATH", &bin).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }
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
        kept.on_build(&up["build"])
    });
    assert_eq!(
        launched(),
        "",
        "the release build opens the migrated store and is started first"
    );
}

#[test]
fn a_changed_setting_or_path_starts_the_lanes_again_though_an_up_was_killed_and_down_lets_a_session_finish()
 {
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
    let up = |poll: &str, path: &str, more: &[&str]| {
        kept.toy(&[&["--json", "up"], more].concat())
            .env(toy::POLL_MS_ENV, poll)
            .env("PATH", path)
            .output()
            .unwrap()
    };
    let read = |output: std::process::Output| -> Value {
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let first = read(up("250", &path, &["--lanes", "1"]));
    works_its_first_session(&kept, &first);
    let session = kept.session_job();
    let started_again_with = |before: &str, passed: &str| {
        until(&kept, "lane-1 is started again", || {
            kept.started_again(1, before)
        });
        let environment = environment_of(&kept.running_member(1));
        assert!(environment.contains(passed), "{environment}");
        assert_eq!(kept.session_job(), session, "the same session runs on");
    };

    let before = kept.running_member(1);
    std::fs::write(&kills, "").unwrap();
    let killed = up("300", &path, &["--change-setting", toy::POLL_MS_ENV]);
    assert!(!killed.status.success() && !kills.exists(), "{killed:?}");
    assert_eq!(kept.member(1).as_ref(), Some(&before));
    let new_poll = format!("{}=300", toy::POLL_MS_ENV);
    assert!(!environment_of(&before).contains(&new_poll));
    let finished = read(up("300", &path, &[]));
    assert_eq!(
        (
            &finished["installed"],
            &finished["moves"],
            &finished["restarts"]
        ),
        (&"unchanged".into(), &false.into(), &true.into()),
        "{finished}"
    );
    started_again_with(&before, &new_poll);

    let before = kept.running_member(1);
    let new_path = format!("{}:{path}", kept.root.join("another-bin").display());
    let changed = read(up("300", &new_path, &[]));
    assert_eq!(
        (
            &changed["installed"],
            &changed["moves"],
            &changed["restarts"]
        ),
        (&"changed".into(), &false.into(), &true.into()),
        "{changed}"
    );
    started_again_with(&before, &format!("PATH={new_path}"));

    let last = kept.running_member(1);
    let same = read(up("300", &new_path, &["--lanes", "2"]));
    assert_eq!(
        (&same["restarts"], &same["installed"]),
        (&false.into(), &"unchanged".into()),
        "{same}"
    );
    until(&kept, "lane-2 runs", || kept.member(2).is_some());
    let foreseen = kept.json(&["down", "--grace", "90m", "--dry-run"]);
    assert_eq!(kept.sql("SELECT count(until) FROM run"), 0, "{foreseen}");
    let down = kept.json(&["down", "--grace", "90m"]);
    assert_eq!(down["now"], false, "{down}");
    for (line, dry_run) in [(&foreseen, true), (&down, false)] {
        let session = &line["in_flight"][0];
        assert_eq!(
            (&line["dry_run"], &session["unit"], &session["at_down"]),
            (&dry_run.into(), &1.into(), &"session_stops".into()),
            "{line}"
        );
    }
    until(&kept, "the lane with nothing to do ends", || {
        kept.member(2).is_none()
    });
    std::thread::sleep(A_ROUND_OF_THE_KEEPER);
    assert!(!kept.closed(), "a session is still running");
    assert_eq!(kept.session_job(), session);
    kept.release();
    until(&kept, "the run closes", || kept.closed());
    assert!(kept.is_done(1), "{}", kept.outputs());
    assert_eq!(kept.attempt_of(1), 1);
    assert_eq!(kept.sql("SELECT count(*) FROM attempt_not_counted"), 0);
    let newest: String =
        kept.read("SELECT name FROM job WHERE tag LIKE 'run%.m1.n%' ORDER BY id DESC LIMIT 1");
    assert_eq!(newest, last, "an up that changes nothing restarts no lane");
}

const HIDDEN_MODEL: &str = "TOY_CODEX_MODEL";
const SET_BY_THE_CODE: &str = "TOY_LANDING_TESTS";

#[test]
fn up_keeping_settings_changes_only_the_stop_time_and_what_is_named_from_a_shell_without_the_runs()
{
    let kept = Kept::new(&["slugify"]);
    let claude = kept.root.join("bin/claude");
    os::write_program(&claude, "#!/bin/sh\nexit 1\n").unwrap();
    let inherited = std::env::var_os("PATH").unwrap();
    let path = std::iter::once(claude.parent().unwrap().to_owned())
        .chain(std::env::split_paths(&inherited));
    let path = std::env::join_paths(path).unwrap();
    let first = kept
        .toy(&["--json", "up", "--lanes", "1"])
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(first.status.success(), "{first:?}");
    let first: Value = serde_json::from_slice(&first.stdout).unwrap();
    works_its_first_session(&kept, &first);
    let another_shell = |words: &[&str]| {
        kept.toy(&[&["--json", "up"], words].concat())
            .env_remove(toy::POLL_MS_ENV)
            .env_remove("TOY_WORKER")
            .env(toy::IDLE_MS_ENV, "300")
            .env(toy::SCOPES_ENV, "1")
            .env(toy::IMPLEMENTER_ENV, "/hides-the-model")
            .env(HIDDEN_MODEL, "read-only-without-an-implementer")
            .env("PATH", &path)
            .output()
            .unwrap()
    };
    let read = |words: &[&str]| -> Value {
        let output = another_shell(words);
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let refused = |words: &[&str]| {
        let run = kept.status()["run"].clone();
        let output = another_shell(words);
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(kept.status()["run"], run);
        String::from_utf8(output.stderr).unwrap()
    };
    let names = |changes: &Value| -> Vec<String> {
        let changes = changes.as_array().unwrap().iter();
        changes
            .map(|change| change["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let suggested = refused(&["--until", "5h"]);
    assert!(suggested.contains("add: --keep-settings"), "{suggested}");

    let lane = kept.running_member(1);
    let later = read(&["--keep-settings", "--until", "5h"]);
    assert!(first["run"]["until"].is_null(), "{first}");
    assert!(!later["run"]["until"].is_null(), "{later}");
    assert_eq!(
        (&later["installed"], &later["restarts"], &later["settings"]),
        (&"unchanged".into(), &false.into(), &serde_json::json!([])),
        "{later}"
    );
    assert_eq!(
        names(&later["ignored_settings"]),
        [
            HIDDEN_MODEL,
            toy::IDLE_MS_ENV,
            toy::IMPLEMENTER_ENV,
            toy::SCOPES_ENV
        ],
        "{later}"
    );
    assert_eq!(kept.running_member(1), lane, "no lane starts again");

    let named = [
        "--keep-settings",
        "--change-setting",
        toy::IDLE_MS_ENV,
        "--hand-back",
    ];
    let changed = read(&named);
    assert_eq!(names(&changed["settings"]), [toy::IDLE_MS_ENV], "{changed}");
    let ignored = [HIDDEN_MODEL, toy::IMPLEMENTER_ENV, toy::SCOPES_ENV];
    assert_eq!(names(&changed["ignored_settings"]), ignored);
    assert_eq!(changed["run"]["until"], later["run"]["until"], "{changed}");
    until(&kept, "lane-1 is started again", || {
        kept.started_again(1, &lane)
    });
    let environment = environment_of(&kept.running_member(1));
    for part in [
        format!("{}=300", toy::IDLE_MS_ENV),
        format!("{}={LANES_POLL_MS}", toy::POLL_MS_ENV),
        String::from("TOY_WORKER="),
    ] {
        assert!(environment.contains(&part), "{part} in {environment}");
    }
    for name in ignored {
        assert!(!environment.contains(name), "{name} in {environment}");
    }

    let service = runtime_service_dir().join(format!("wf-keeper-{}.service", kept.store_tail()));
    let text = std::fs::read_to_string(&service).unwrap();
    let from_before_the_code_set_it: String = text
        .split_inclusive('\n')
        .filter(|line| !line.contains(SET_BY_THE_CODE))
        .collect();
    assert_ne!(from_before_the_code_set_it, text);
    std::fs::write(&service, from_before_the_code_set_it).unwrap();
    let previewed = read(&["--keep-settings", "--dry-run"]);
    std::fs::remove_file(&service).unwrap();
    assert_eq!(
        names(&previewed["settings"]),
        [SET_BY_THE_CODE],
        "{previewed}"
    );
    let ignored = names(&previewed["ignored_settings"]);
    assert!(
        ignored.contains(&String::from(toy::SCOPES_ENV))
            && !ignored.contains(&String::from(SET_BY_THE_CODE)),
        "{previewed}"
    );
    let unread = refused(&["--keep-settings", "--until", "6h"]);
    let still_gone = !service.exists();
    std::fs::write(&service, text).unwrap();
    assert!(still_gone, "a refused up installs no keeper");
    assert!(
        unread.contains("could not read the settings the open run has"),
        "{unread}"
    );
}

#[test]
fn up_like_the_last_run_from_an_empty_shell_has_its_kinds_labels_and_variables_and_no_stop_time() {
    let kept = Kept::new(&["slugify"]);
    let first = kept.json(&[
        "up", "--kind", "queue=2", "--only", "night", "--grace", "7m", "--until", "2h",
    ]);
    let other_path = format!("{}:/another-place", std::env::var("PATH").unwrap());
    let from_an_empty_shell = |words: &[&str]| {
        kept.toy(&[&["--json", "up"], words].concat())
            .env_remove(toy::POLL_MS_ENV)
            .env_remove("TOY_WORKER")
            .env(toy::IDLE_MS_ENV, "300")
            .env("PATH", &other_path)
            .output()
            .unwrap()
    };
    let beside_an_open_run = from_an_empty_shell(&["--like-last"]);
    let why = String::from_utf8(beside_an_open_run.stderr).unwrap();
    assert!(why.contains("run 1 is open"), "{why}");
    kept.json(&["down", "--now"]);
    until(&kept, "the run closes", || kept.closed());

    let output = from_an_empty_shell(&["--like-last"]);
    assert!(output.status.success(), "{output:?}");
    let said = String::from_utf8(output.stderr).unwrap();
    for part in [
        String::from("taken over from run 1"),
        format!("{}: \"{LANES_POLL_MS}\"", toy::POLL_MS_ENV),
        String::from("its stop time: this run has none"),
        String::from("its PATH and HOME: this run passes on those of this shell"),
    ] {
        assert!(said.contains(&part), "{part} in {said}");
    }
    let second: Value = serde_json::from_slice(&output.stdout).unwrap();
    for part in ["lanes", "kinds", "only", "grace"] {
        assert_eq!(second["run"][part], first["run"][part], "{second}");
    }
    assert!(!first["run"]["until"].is_null(), "{first}");
    assert!(second["run"]["until"].is_null(), "{second}");
    assert_eq!(second["ignored_settings"][0]["name"], toy::IDLE_MS_ENV);
    until(&kept, "lane-1 runs", || kept.member(1).is_some());
    let environment = environment_of(&kept.running_member(1));
    for (name, value) in [
        ("PATH", other_path.as_str()),
        (toy::IDLE_MS_ENV, LANES_IDLE_MS),
        (toy::POLL_MS_ENV, LANES_POLL_MS),
        ("TOY_WORKER", kept.root.join("worker.sh").to_str().unwrap()),
    ] {
        let part = format!("{name}={value}");
        assert!(environment.contains(&part), "{part} in {environment}");
    }
    kept.json(&["down", "--now"]);
}

#[test]
fn a_run_keeps_its_build_when_all_of_it_is_killed_moves_to_another_under_its_session_and_goes_back()
{
    let kept = Kept::installed(&["slugify", "clamp"]);
    let before = kept.landed();
    let first_on_the_path = kept.root.join("first-on-the-path");
    let path = format!(
        "{}:{}",
        first_on_the_path.display(),
        std::env::var("PATH").unwrap()
    );
    let first = kept.json_with_path(&path, &["up", "--lanes", "1"]);
    works_its_first_session(&kept, &first);
    until(&kept, "the lander runs", || {
        kept.member(THE_LANDERS_SEAT).is_some()
    });
    let session = kept.session_job();
    assert!(kept.status()["on_another_build"].is_null());

    kept.install(another_build_of_toy());
    let apart = kept.status()["on_another_build"].clone();
    assert_eq!(apart["run"], first["build"], "{apart}");
    assert_ne!(apart["installed"], first["build"], "{apart}");
    let human = String::from_utf8(kept.toy(&["status"]).output().unwrap().stdout).unwrap();
    assert!(
        human.starts_with("the installed wf build ") && human.contains("up moves them onto it"),
        "{human}"
    );

    let keeper = first["keeper"].as_str().unwrap();
    let killed = [1, THE_LANDERS_SEAT].map(|seat| (seat, kept.running_member(seat)));
    kill(&kept, keeper);
    for (_, job) in &killed {
        kill(&kept, job);
    }
    until(
        &kept,
        "the new keeper starts the lane and lander again",
        || {
            killed
                .iter()
                .all(|(seat, job)| kept.started_again(*seat, job))
        },
    );
    assert!(kept.on_build(&first["build"]), "only up moves the run");
    let old = kept
        .repo
        .join(".wf/run")
        .join(first["build"].as_str().unwrap());
    let image = old.join("toy");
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

    let held = kept.running_member(1);
    let moved = kept.json_with_path(&path, &["up", "--lanes", "1"]);
    assert_eq!(
        (&moved["moves"], &moved["installed"], &moved["build"]),
        (&true.into(), &"changed".into(), &apart["installed"]),
        "{moved}"
    );
    let way_back = PathBuf::from(moved["way_back"]["dir"].as_str().unwrap());
    assert_eq!(moved["way_back"]["build"], first["build"], "{moved}");
    until(
        &kept,
        "the keeper moves the run onto the installed wf build",
        || kept.on_build(&moved["build"]),
    );
    until(
        &kept,
        "lane-1 is started again from the installed wf build",
        || kept.started_again(1, &held),
    );
    let status = kept.status();
    assert_eq!(status["way_back"], moved["way_back"]);
    assert!(status["on_another_build"].is_null());
    assert_eq!(
        kept.session_job(),
        session,
        "the session runs on as the same job through the kill and the move"
    );
    let again = kept.json_with_path(&path, &["up", "--lanes", "1"]);
    assert_eq!(again["moves"], false, "{again}");
    assert!(image.exists(), "the session still needs its submit command");

    kept.release_only("slugify");
    until(
        &kept,
        "the unit lands and the new wf build starts a session of its own",
        || kept.is_done(1) && kept.started("clamp"),
    );
    until(
        &kept,
        "the old wf build is removed after the session ends",
        || !old.exists(),
    );
    assert_eq!(kept.attempt_of(1), 1, "each new lane resumed the claim");
    assert_eq!(kept.sessions_of(1), 1, "one session did the unit's work");
    assert_eq!(
        kept.sql("SELECT count(*) FROM attempt_not_counted"),
        0,
        "nothing was handed back"
    );
    let landed = kept.landed();
    assert_eq!(landed, before + 1);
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

    let of_the_new_build = kept.running_member(1);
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

    let service_file = runtime_service_dir().join(format!("{keeper}.service"));
    let service = std::fs::read_to_string(&service_file).unwrap();
    kept.puts_git_in(&first_on_the_path, "2.39.5");
    for args in [&["up", "--back", "--dry-run"][..], &["up", "--back"]] {
        let refused = kept.toy(args).output().unwrap();
        assert!(!refused.status.success(), "{args:?}: {refused:?}");
        let said = String::from_utf8(refused.stderr).unwrap();
        for part in [
            "up --back changed nothing",
            "git is 2.39.5",
            "need git 2.40 or newer",
            "then run up --back again",
        ] {
            assert!(said.contains(part), "{args:?}: {part}: {said}");
        }
    }
    assert!(kept.on_build(&moved["build"]));
    assert_eq!(kept.status()["way_back"], moved["way_back"]);
    assert_eq!(std::fs::read_to_string(&service_file).unwrap(), service);
    assert_eq!(
        kept.running_member(1),
        of_the_new_build,
        "a refused up --back stops no lane"
    );
    std::fs::remove_file(first_on_the_path.join("git")).unwrap();

    let preview = kept.json(&["up", "--back", "--dry-run"]);
    assert_eq!(states(&preview), expected, "{preview}");
    assert!(kept.on_build(&moved["build"]));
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
    assert!(!has_a_process(&of_the_new_build));
    assert_eq!(
        kept.sql("SELECT count(*) FROM job WHERE tag LIKE 't2.a1.%' AND ended_at IS NULL"),
        0,
        "no session of the new wf build is left running"
    );
    kept.release();
    until(&kept, "the kept wf build lands the other unit", || {
        kept.is_done(2)
    });
    assert_eq!((kept.attempt_of(1), kept.attempt_of(2)), (1, 2));
    assert_eq!(kept.landed(), landed + 1, "nothing landed twice");
    assert!(
        kept.on_build(&first["build"]),
        "the wf build it went back to is the one that runs"
    );
    let again = kept.toy(&["up", "--back"]).output().unwrap();
    assert!(!again.status.success(), "{again:?}");
    let said = String::from_utf8(again.stderr).unwrap();
    assert!(said.contains("up --back changed nothing"), "{said}");
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "how soon lanes claim again is measured on the clock"
)]
fn up_hands_a_session_back_only_when_told_and_one_killed_while_it_holds_claims_lets_lanes_claim_again()
 {
    let kept = Kept::installed(&["slugify", "clamp"]);
    kept.json(&["tracker", "park", "2"]);
    let first = kept.json(&["up", "--lanes", "1"]);
    works_its_first_session(&kept, &first);
    let same = kept.json(&["up", "--lanes", "2", "--dry-run"]);
    assert_eq!(same["moves"], false, "{same}");
    assert_eq!(same["in_flight"][0]["fate"], "carries_on", "{same}");
    kept.json(&["up", "--lanes", "2"]);
    until(&kept, "the lane with nothing to do runs", || {
        kept.member(2).is_some()
    });

    kept.install(another_build_of_toy());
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
    let reworded = kept.json(&["up", "--dry-run"]);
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
    let refused = kept.toy(&["up"]).output().unwrap();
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
    assert!(
        kept.on_build(&first["build"]),
        "up moved nothing while it would hand a session back"
    );
    assert_eq!(
        copies(),
        1,
        "a refused move must leave only the current copy"
    );

    let said_while_it_waits = kept.root.join("up-waits.err");
    let mut waiting = kept
        .toy(&["--json", "up", "--when-quiet", "10m", "--hold-claims"])
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(&said_while_it_waits).unwrap())
        .spawn()
        .unwrap();
    until(&kept, "status says that claims are held", || {
        kept.status()["claims_held"]["until"].is_string()
    });
    until(&kept, "up says on stderr what it waits for", || {
        std::fs::read_to_string(&said_while_it_waits)
            .unwrap()
            .lines()
            .any(|line| line.contains("up waits until ") && line.contains(" for unit 1"))
    });
    kept.json(&["tracker", "unpark", "2"]);
    let looks_at_the_hold = || kept.looks_since_it_said_claims_are_held("lane-2");
    let looked = looks_at_the_hold();
    until(
        &kept,
        "the free lane looks twice more and finds claims held",
        || looks_at_the_hold() >= looked + 2,
    );
    assert_eq!(kept.state_of(2), "queued", "{}", kept.outputs());
    waiting.kill().unwrap();
    waiting.wait().unwrap();
    let killed = Instant::now();
    until(&kept, "a lane claims the queued unit", || {
        kept.started("clamp")
    });
    assert!(killed.elapsed() < Duration::from_secs(60));
    assert!(kept.on_build(&first["build"]));
    assert!(kept.status()["claims_held"].is_null());

    let moved = kept.json(&["up", "--hand-back"]);
    assert_eq!(moved["moves"], true, "{moved}");
    assert_eq!(moved["in_flight"][0]["fate"], "handed_back", "{moved}");
    until(
        &kept,
        "the lane on the installed wf build hands the session back",
        || kept.sql("SELECT count(*) FROM attempt_not_counted WHERE unit = 1 AND attempt = 1") == 1,
    );
}

#[test]
fn a_session_runs_on_through_two_restarts_of_its_lane_and_a_hold_and_the_free_lane_claims_after_go_on()
 {
    let kept = Kept::new(&["slugify", "clamp"]);
    kept.json(&["tracker", "park", "2"]);
    let first = kept.json(&["up", "--lanes", "1"]);
    works_its_first_session(&kept, &first);
    comes_back_from_two_restarts_at_once(&kept);
    kept.json(&["up", "--lanes", "2"]);
    let held = kept.json(&["hold", "--for", "1h", "--note", "a game"]);
    assert_eq!(
        (&held["by"], &held["why"]),
        (&"owner".into(), &"a game".into())
    );
    kept.json(&["tracker", "unpark", "2"]);
    let holder: String = kept.read("SELECT holder FROM unit WHERE id = 1");
    let free_seat = if holder == "lane-1" { 2 } else { 1 };
    until(&kept, "the free lane runs", || {
        kept.member(free_seat).is_some()
    });
    let free = kept.running_member(free_seat);
    until(&kept, "the free lane looks twice at the hold", || {
        kept.looks_since_it_said_claims_are_held(&format!("lane-{free_seat}")) >= 2
    });
    kept.release_only("slugify");
    until(&kept, "the unit in flight lands during the hold", || {
        kept.is_done(1)
    });
    for (seat, outcome) in [(1, "handed off"), (THE_LANDERS_SEAT, "landed")] {
        let member = kept.running_member(seat);
        let says_its_outcome = || {
            kept.output_of(&member)
                .lines()
                .any(|line| line.starts_with("unit 1 at attempt 1") && line.contains(outcome))
        };
        until(
            &kept,
            &format!("{member} writes {outcome} to its output file"),
            says_its_outcome,
        );
        let output = kept.output_of(&member);
        assert!(
            !output.contains(" INFO "),
            "the output file of {member} is kept, so no info line with a session's prompt belongs there:\n{output}"
        );
    }
    assert_eq!((kept.sessions_of(1), kept.attempt_of(1)), (1, 1));
    assert_eq!(kept.state_of(2), "queued", "{}", kept.outputs());
    assert_eq!(kept.status()["held_by_hand"]["why"], "a game");
    kept.json(&["go-on"]);
    until(&kept, "a lane claims the queued unit", || {
        kept.started("clamp")
    });
    assert!(kept.status()["held_by_hand"].is_null());
    assert_eq!(
        kept.running_member(free_seat),
        free,
        "the hold restarted no lane"
    );
}

fn comes_back_from_two_restarts_at_once(kept: &Kept) {
    let session = kept.session_job();
    let mut processes = vec![kept.running_member(1)];
    for _ in 0..2 {
        let said = kept.json(&["restart", "1", "--note", "it hangs"]);
        let lane = &said["members"][0];
        assert_eq!(
            (&lane["name"], &lane["came_back"]),
            (&"lane-1".into(), &true.into()),
            "{said}"
        );
        let new = kept.running_member(1);
        assert_eq!(lane["job"], new.as_str(), "{said}");
        assert!(!processes.contains(&new), "{processes:?}");
        processes.push(new);
    }
    assert_eq!(kept.session_job(), session, "the session ran on");
}

#[test]
fn a_lane_for_one_goal_takes_only_its_label_and_leaves_the_rest_to_others_once_it_is_ended() {
    let kept = Kept::new(&["slugify", "clamp", "chunks"]);
    let [other, unlabelled, labelled] = ["slugify", "clamp", "chunks"].map(|f| kept.id_of(f));
    let label = |unit: i64| {
        kept.json(&["tracker", "label", &unit.to_string(), "+slow"]);
    };
    kept.json(&["up", "--lanes", "1"]);
    until(&kept, "lane-1 works a unit of its own", || {
        kept.started("slugify")
    });
    let line = kept.lane_in_status("lane-1");
    assert_eq!(line["unit"], other, "{line}");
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
        kept.started("chunks")
    });
    let shown = || kept.status()["goal_lanes"][0].clone();
    let started = shown();
    assert_eq!(started["unit"], labelled, "{started}");
    assert_eq!(
        kept.state_of(unlabelled),
        "queued",
        "the unit without the label, first in the queue, is left"
    );
    label(unlabelled);
    goal_lane(
        &["goal", "trim-tests", "no test over 10 seconds"],
        "three tests are half the time",
    );
    let held = shown();
    assert_eq!(held["goal"]["text"], "no test over 10 seconds", "{held}");
    assert_eq!(held["job"], started["job"], "{held}");
    goal_lane(&["end", "trim-tests"], "the goal is met");
    kept.release_only("chunks");
    until(&kept, "the goal lane is gone with its unit through", || {
        kept.is_done(labelled) && shown().is_null()
    });
    assert_eq!(kept.attempt_of(labelled), 1);
    assert_eq!(
        kept.sessions_of(labelled),
        1,
        "one session did the unit through the new goal and the end"
    );
    assert_eq!(kept.state_of(unlabelled), "queued");
    kept.release_only("slugify");
    until(
        &kept,
        "another lane takes the unit left under the label",
        || kept.started("clamp"),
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
        self.read(&format!(
            "SELECT {column} FROM candidate WHERE unit = {unit} ORDER BY id DESC LIMIT 1"
        ))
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
    let kept = Kept::scoped(&["slugify", "chunks"], "slugify", "chunks");
    let (chunks, slugify) = (kept.id_of("chunks"), kept.id_of("slugify"));
    let up = kept.json(&["up", "--lanes", "2"]);
    let seedable: Vec<&str> = toy::every_function()
        .map(|function| function.name)
        .collect();
    assert_eq!(
        up["unit_scopes"],
        serde_json::json!(seedable),
        "every function toy::seed accepts needs a scope, or its unit goes to the operator: declare them from toy::every_function() in with_scopes: {up}"
    );
    for unit in [chunks, slugify] {
        until(&kept, &format!("unit {unit} lands"), || kept.is_done(unit));
    }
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
    for (id, name) in [(slugify, "slugify"), (chunks, "chunks")] {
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
    assert_eq!(kept.attempt_of(chunks), 2);

    for scope in ["slugify", "chunks"] {
        until(&kept, &format!("{scope}'s lander ends"), || {
            let jobs = kept.scope_lander_jobs(scope);
            !jobs.is_empty() && jobs.iter().all(|(_, ending)| !ending.is_null())
        });
        for (state, ending) in &kept.scope_lander_jobs(scope) {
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
    kept.started_all_without_reading_an_image_whole();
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
    let waits = kept.toy(&["status"]).output().unwrap();
    let waits = String::from_utf8(waits.stdout).unwrap();
    assert!(
        waits.contains("planned command 2 (resize 99 1 2) failed at "),
        "{waits}"
    );
    assert!(waits.contains("    | error: "), "{waits}");
    let told = kept.json(&["news", "--since", "10m"]).to_string();
    assert_eq!(
        told.matches("\"planned_command_failed\"").count(),
        1,
        "{told}"
    );
    kept.json(&["at", "dismiss", "2", "--note", "there is no unit 99"]);
    let waits = kept.toy(&["status"]).output().unwrap();
    let waits = String::from_utf8(waits.stdout).unwrap();
    assert!(!waits.contains("planned command 2"), "{waits}");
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
