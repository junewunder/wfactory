#![allow(dead_code)]

pub mod crash_points;
pub mod fake_gh;
pub mod left_behind;
pub mod owner_session;
pub mod seeded;

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Once};

use jiff::{SignedDuration, Timestamp};
use lane::{
    Ask, Check, Checked, ClaudeCode, Clock, Landed, MustRunTests, Outcome, Refusal, Repo, RunCheck,
    Said, SessionEnv, Settings, Setup, Stop, Submitted, Transcript, Verdict, VirtualClock, Worker,
    Workspace,
};
use os::{End, How, JobSpec, Observed};
use store::Store;
use test_services::Scripted;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracker::{Claim, Tracker, Unit};
use uuid::Uuid;

pub const STORE_ID: u128 = 0x0190_0000_0000_7000_8000_0000_0000_1a4e;
pub const GREETING: &str = "greeting.txt";
pub const TTL: SignedDuration = SignedDuration::from_mins(30);
pub const CLAUDE_PROJECTS: &str = "claude-projects";

pub fn first_build() -> os::Build {
    os::Build::of(b"the build a test runs unless it names another")
}

pub fn next_build() -> os::Build {
    os::Build::of(b"the build installed after it")
}

pub fn installed_first_build(_: &Path) -> Result<os::Build, os::BuildUnread> {
    Ok(first_build())
}

pub fn start() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

pub fn long_ago_and_far_ahead() -> [Timestamp; 2] {
    ["2020-01-01T00:00:00Z", "2040-01-01T00:00:00Z"].map(|start| start.parse().unwrap())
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
            "-c",
            "init.defaultBranch=main",
            "-c",
            "maintenance.auto=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub const SUBMODULE: &str = "lib";
pub const SUBMODULE_IN_IT: &str = "lib/deep";
pub const IN_EACH_SUBMODULE: &str = "tracked.txt";

fn with_local_submodules(dir: &Path, args: &[&str]) {
    let local = ["-c", "protocol.file.allow=always", "submodule", "--quiet"];
    git(dir, &[&local, args].concat());
}

pub fn commit_nested_submodules(tree: &Path, made_in: &Path) {
    let [lib, deep] = ["made-lib", "made-deep"].map(|name| made_in.join(name));
    for repo in [&lib, &deep] {
        std::fs::create_dir(repo).unwrap();
        git(repo, &["init", "-q"]);
        std::fs::write(repo.join(IN_EACH_SUBMODULE), "one\n").unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "first"]);
    }
    with_local_submodules(&lib, &["add", deep.to_str().unwrap(), "deep"]);
    git(&lib, &["commit", "-q", "-m", "hold a submodule"]);
    with_local_submodules(tree, &["add", lib.to_str().unwrap(), SUBMODULE]);
    git(tree, &["commit", "-q", "-m", "hold submodules"]);
    check_out_submodules(tree);
}

pub fn check_out_submodules(tree: &Path) {
    with_local_submodules(tree, &["update", "--init", "--recursive"]);
}

pub type CheckBehaviour = Arc<dyn Fn(&JobSpec) -> Vec<Observed> + Send + Sync>;

pub fn ask_probes(
    store: &mut Store,
    probes: &[tracker::Probe],
    clock: &dyn Fn() -> Timestamp,
) -> lane::Between {
    let ran = tracker::Probes::new(store).run_due(probes, clock).unwrap();
    if ran.is_empty() {
        lane::Between::NothingDue
    } else {
        lane::Between::Ran(String::from("probes"))
    }
}

pub fn ended(how: How) -> Observed {
    Observed::Ended(End {
        how,
        ended_at: None,
        memory_peak: None,
        cpu_ns: None,
        timed_out: false,
        asleep: None,
    })
}

pub fn exited(code: i32) -> Observed {
    ended(How::Exited { code })
}

pub type Scoped = Arc<Mutex<Vec<Result<lane::SessionScope, String>>>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub unit: i64,
    pub attempt: u32,
    pub path: String,
    pub content: String,
}

pub type Readings = Arc<Mutex<Vec<Reading>>>;

#[derive(Debug, Clone, Default)]
pub struct SessionPlan {
    pub git_first: Vec<Vec<String>>,
    pub greeting: Option<String>,
    pub writes: Vec<(String, String)>,
    pub copies: Vec<(String, String)>,
    pub renames: Vec<(String, String)>,
    pub removes: Vec<String>,
    pub asks: Vec<lane::OwnerQuestion>,
    pub starts: Vec<String>,
    pub runs_checks: Vec<String>,
    pub writes_after_checks: Vec<(String, String)>,
    pub waits: Option<String>,
    pub submits: Vec<(Submitted, String)>,
    pub finds: Vec<lane::Finding>,
    pub then: Vec<Observed>,
    pub output: Option<String>,
    pub recall_first: bool,
    pub scoped: Option<Scoped>,
    pub reads_what_its_prompt_names: Option<Readings>,
}

impl SessionPlan {
    pub fn done(greeting: &str) -> SessionPlan {
        SessionPlan {
            greeting: Some(greeting.to_owned()),
            writes: Vec::new(),
            submits: vec![(Submitted::Done, format!("wrote {greeting}"))],
            then: vec![exited(0)],
            ..SessionPlan::default()
        }
    }

    pub fn writes(file: &str, content: &str) -> SessionPlan {
        SessionPlan {
            writes: vec![(file.to_owned(), content.to_owned())],
            submits: vec![(Submitted::Done, format!("wrote {file}"))],
            then: vec![exited(0)],
            ..SessionPlan::default()
        }
    }

    pub fn commits_nothing() -> SessionPlan {
        let commit = ["commit", "-q", "--allow-empty", "-m", "nothing changed"];
        SessionPlan {
            git_first: vec![commit.map(String::from).to_vec()],
            submits: vec![(Submitted::Done, String::from("changed nothing"))],
            then: vec![exited(0)],
            ..SessionPlan::default()
        }
    }

    pub fn says(outcome: Submitted, report: &str) -> SessionPlan {
        SessionPlan {
            greeting: None,
            writes: Vec::new(),
            submits: vec![(outcome, report.to_owned())],
            then: vec![exited(0)],
            ..SessionPlan::default()
        }
    }

    pub fn finds(findings: &[lane::Finding]) -> SessionPlan {
        SessionPlan {
            finds: findings.to_vec(),
            ..SessionPlan::ends(vec![exited(0)])
        }
    }

    pub fn finds_nothing_more() -> SessionPlan {
        SessionPlan::says(Submitted::Pass, "nothing more")
    }

    pub fn ends(then: Vec<Observed>) -> SessionPlan {
        SessionPlan {
            greeting: None,
            writes: Vec::new(),
            submits: Vec::new(),
            then,
            ..SessionPlan::default()
        }
    }
}

pub const SESSION_OUTPUT: &str = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"greeting.txt"}},{"type":"tool_use","name":"Bash","input":{"command":"wf submit --outcome done"}}]}}
{"type":"result","subtype":"success","duration_ms":1500,"num_turns":3,"total_cost_usd":0.25}
"#;

pub const LIMIT_TEXT_ONLY: &str = r#"{"type":"system","subtype":"init","session_id":"s"}
{"type":"result","subtype":"success","is_error":true,"duration_ms":380,"num_turns":1,"result":"You've hit your limit · resets 3pm","session_id":"s"}
"#;

pub fn ended_by_the_limit(writes: &str, output: &str) -> SessionPlan {
    SessionPlan {
        writes: vec![(String::from("draft.txt"), writes.to_owned())],
        output: Some(output.to_owned()),
        ..SessionPlan::ends(vec![exited(1)])
    }
}

pub fn usage_path(harness: &Harness) -> PathBuf {
    harness.dir.path().join("machine-state").join("usage.json")
}

pub fn times_of(
    harness: &Harness,
    unit: tracker::UnitId,
    event: impl std::fmt::Display,
) -> Vec<Timestamp> {
    harness
        .sql()
        .prepare("SELECT at FROM transition WHERE machine = 'unit' AND subject = ?1 AND event = ?2 ORDER BY id")
        .unwrap()
        .query_map(rusqlite::params![unit.0, event.to_string()], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
        .map(|at| Timestamp::from_millisecond(at.unwrap()).unwrap())
        .collect()
}

pub fn claimed_at(harness: &Harness, unit: tracker::UnitId) -> Vec<Timestamp> {
    times_of(harness, unit, "claim")
}

pub type SessionOfUnit = Arc<dyn Fn(tracker::UnitId, &JobSpec) -> SessionPlan + Send + Sync>;

pub struct Harness {
    pub dir: tempfile::TempDir,
    pub origin: PathBuf,
    pub root: PathBuf,
    pub state_dir: PathBuf,
    pub db: PathBuf,
    pub os: Arc<Scripted>,
    pub clock: Arc<VirtualClock>,
    pub worker: ClaudeCode,
    pub sessions: Arc<Mutex<VecDeque<SessionPlan>>>,
    pub session_of_unit: Arc<Mutex<Option<SessionOfUnit>>>,
    pub reviews: Arc<Mutex<VecDeque<SessionPlan>>>,
    pub checks: Arc<Mutex<BTreeMap<String, CheckBehaviour>>>,
    pub check_answers: Arc<Mutex<Vec<lane::CheckRun>>>,
    store_made: Once,
}

impl Harness {
    pub fn new() -> Harness {
        Harness::under(os::SERVICE_MANAGER)
    }

    pub fn under(runner: &'static str) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        seeded::repositories_in(dir.path());
        let origin = dir.path().join(seeded::ORIGIN);
        let root = dir.path().join(seeded::FACTORY);
        Harness::made(runner, dir, origin, root)
    }

    pub fn at(now: Timestamp) -> Harness {
        let harness = Harness::new();
        harness.clock.suspend(now.duration_since(start()));
        harness
    }

    pub fn with_repositories(dir: tempfile::TempDir, origin: PathBuf, root: PathBuf) -> Harness {
        Harness::made(os::SERVICE_MANAGER, dir, origin, root)
    }

    fn made(
        runner: &'static str,
        dir: tempfile::TempDir,
        origin: PathBuf,
        root: PathBuf,
    ) -> Harness {
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        let db = state_dir.join("state.db");
        let projects_dir = Some(dir.path().join(CLAUDE_PROJECTS));
        let harness = Harness {
            dir,
            origin,
            root,
            state_dir,
            db,
            os: Arc::new(Scripted::called(runner)),
            clock: Arc::new(VirtualClock::new(start())),
            worker: ClaudeCode {
                projects_dir,
                ..ClaudeCode::new("haiku")
            },
            sessions: Arc::new(Mutex::new(VecDeque::new())),
            session_of_unit: Arc::default(),
            reviews: Arc::new(Mutex::new(VecDeque::new())),
            checks: Arc::new(Mutex::new(BTreeMap::new())),
            check_answers: Arc::new(Mutex::new(Vec::new())),
            store_made: Once::new(),
        };
        harness.behave();
        crash_points::watch(&harness);
        harness
    }

    pub fn store(&self) -> Store {
        self.store_made.call_once(|| {
            if !self.db.exists() {
                seeded::store_at(&self.db);
            }
        });
        Store::open(&self.db, Uuid::from_u128(STORE_ID)).unwrap()
    }

    pub fn store_branch(&self, unit: i64) -> String {
        let tag = tracker::branch_tag(self.store().sql().unwrap()).unwrap();
        tracker::branch_in_store(&tag, tracker::UnitId(unit))
    }

    pub fn branch(&self, unit: i64) -> String {
        lane::unit_branch(&self.store(), tracker::UnitId(unit)).unwrap()
    }

    pub fn sql(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.db).unwrap()
    }

    pub fn setup<'a>(&'a self, store: &'a mut Store, worker: &'a dyn Worker) -> Setup<'a> {
        Setup {
            store,
            os: &*self.os,
            clock: &*self.clock,
            worker,
            named_workers: Default::default(),
            repo: Repo::new(&self.root),
            state_dir: self.state_dir.clone(),
            settings: Settings {
                checks_run_again: 0,
                first_poll: SignedDuration::MAX,
                ..Settings::new(
                    "lane",
                    vec![String::from("/opt/wf/bin/wf"), String::from("submit")],
                    first_build(),
                    lane::Gh::on(self.clock.clone()),
                )
            },
            passed_env: BTreeMap::from([(String::from("PATH"), String::from("/usr/bin"))]),
            prepare: None,
            watched: lane::Watched::default(),
            between_polls: None,
            kind: None,
            taken_by: None,
            scopes: None,
        }
    }

    pub fn claim(&self, title: &str) -> Claim {
        let mut store = self.store();
        let mut tracker = Tracker::new(&mut store);
        tracker
            .add(
                title,
                "Make the greeting say hello, world.",
                "unit",
                self.clock.now(),
            )
            .unwrap();
        self.claim_next("lane")
    }

    pub fn expire(&self) -> Vec<Unit> {
        lane::expire_claims_of_gone_holders(
            &mut self.store(),
            &self.state_dir,
            tracker::DEFAULT_MAX_ATTEMPTS,
            self.clock.now(),
        )
        .unwrap()
    }

    pub fn claim_next(&self, holder: &str) -> Claim {
        self.expire();
        let mut store = self.store();
        match Tracker::new(&mut store)
            .claim(holder, TTL, self.clock.now())
            .unwrap()
        {
            Ok(claim) => claim,
            Err(wait) => panic!("nothing to claim: {wait}"),
        }
    }

    pub fn unit(&self, claim: &Claim) -> Unit {
        let mut store = self.store();
        Tracker::new(&mut store).show(claim.unit.id).unwrap().0
    }

    pub fn plan(&self, plan: SessionPlan) {
        self.sessions.lock().unwrap().push_back(plan);
    }

    pub fn sessions_know_their_unit(
        &self,
        plan: impl Fn(tracker::UnitId, &JobSpec) -> SessionPlan + Send + Sync + 'static,
    ) {
        *self.session_of_unit.lock().unwrap() = Some(Arc::new(plan));
    }

    pub fn plan_review(&self, plan: SessionPlan) {
        self.reviews.lock().unwrap().push_back(plan);
    }

    pub fn check_ends(&self, command: &str, then: Vec<Observed>) {
        self.check_does(command, move |_| then.clone());
    }

    pub fn check_fails_on_the_work_only(&self, command: &str, code: i32) {
        let base = self.state_dir.join(lane::BASE_DIR);
        self.check_does(command, move |spec| {
            if spec.dir.starts_with(&base) {
                vec![exited(0)]
            } else {
                vec![exited(code)]
            }
        });
    }

    pub fn check_does(
        &self,
        command: &str,
        behave: impl Fn(&JobSpec) -> Vec<Observed> + Send + Sync + 'static,
    ) {
        self.checks
            .lock()
            .unwrap()
            .insert(command.to_owned(), Arc::new(behave));
    }

    pub fn setup_on<'a>(
        &'a self,
        store: &'a mut Store,
        worker: &'a dyn Worker,
        clock: &'a dyn Clock,
    ) -> Setup<'a> {
        Setup {
            clock,
            ..self.setup(store, worker)
        }
    }

    fn behave(&self) {
        let sessions = self.sessions.clone();
        let session_of_unit = self.session_of_unit.clone();
        let reviews = self.reviews.clone();
        let checks = self.checks.clone();
        let answers = self.check_answers.clone();
        let clock = self.clock.clone();
        let db = self.db.clone();
        let projects = self.dir.path().join(CLAUDE_PROJECTS);
        let os = std::sync::Arc::downgrade(&self.os);
        let state_dir = self.state_dir.clone();
        self.os.on_start(move |spec| {
            if matches!(
                spec.command.first().map(String::as_str),
                Some("claude" | "codex")
            ) {
                keep_transcript(&projects, spec);
                let planned_review = if is_review(&db, spec) {
                    reviews.lock().unwrap().pop_front()
                } else {
                    None
                };
                let of_unit = session_of_unit.lock().unwrap().clone();
                let plan = planned_review
                    .or_else(|| of_unit.map(|plan| plan(unit_of(spec), spec)))
                    .or_else(|| is_asked_what_else(&db, spec).then(SessionPlan::finds_nothing_more))
                    .or_else(|| sessions.lock().unwrap().pop_front())
                    .unwrap_or_else(|| panic!("no session planned for {:?}", spec.name));
                let os = os.upgrade().unwrap();
                act(
                    &plan,
                    spec,
                    &Acting {
                        db: &db,
                        os: &os,
                        clock: &clock,
                        state_dir: &state_dir,
                        answers: &answers,
                    },
                );
                plan.then
            } else {
                check_acts(spec, &checks)
            }
        });
    }
}

fn unit_of(spec: &JobSpec) -> tracker::UnitId {
    tracker::UnitId(spec.env["WF_UNIT"].parse().unwrap())
}

fn is_review(db: &Path, spec: &JobSpec) -> bool {
    holds_of_its_step(db, spec, "kind = 'review'")
}

fn is_asked_what_else(db: &Path, spec: &JobSpec) -> bool {
    holds_of_its_step(
        db,
        spec,
        "kind = 'review' AND json_extract(input, '$.continues') IS NOT NULL",
    )
}

fn holds_of_its_step(db: &Path, spec: &JobSpec, condition: &str) -> bool {
    let effect: i64 = spec.env["WF_EFFECT"].parse().unwrap();
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(
            &format!("SELECT {condition} FROM effect WHERE id = ?1"),
            [effect],
            |row| row.get(0),
        )
        .unwrap()
}

fn keep_transcript(projects: &Path, spec: &JobSpec) {
    let Some(at) = spec.command.iter().position(|arg| arg == "--session-id") else {
        return;
    };
    let dir = projects.join(lane::project_dir_name(&spec.dir));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{}.jsonl", spec.command[at + 1])), "{}\n").unwrap();
}

pub fn arg_after<'a>(spec: &'a JobSpec, flag: &str) -> Option<&'a str> {
    spec.command
        .iter()
        .position(|arg| arg == flag)
        .map(|at| spec.command[at + 1].as_str())
}

pub fn prompt_of(spec: &JobSpec) -> String {
    std::fs::read_to_string(&spec.env["WF_PROMPT_FILE"]).unwrap()
}

fn gathered_files_named_in(prompt: &str) -> impl Iterator<Item = &str> {
    prompt
        .split('`')
        .filter(|words| !words.contains(char::is_whitespace))
        .filter(|path| Path::new(path).starts_with(lane::GATHERED_DIR))
}

struct Acting<'a> {
    db: &'a Path,
    os: &'a Scripted,
    clock: &'a VirtualClock,
    state_dir: &'a Path,
    answers: &'a Mutex<Vec<lane::CheckRun>>,
}

pub fn runner<'a>(
    store: &'a mut Store,
    harness: &'a Harness,
    passed_env: &'a BTreeMap<String, String>,
) -> lane::CheckRunner<'a> {
    lane::CheckRunner {
        inside_hold: None,
        store,
        os: &*harness.os,
        clock: &*harness.clock,
        state_dir: &harness.state_dir,
        passed_env,
        memory_reserve: 0,
        slot_limits: const { &std::collections::BTreeMap::new() },
        machine_file: None,
        stop_timeout: std::time::Duration::from_secs(10),
        poll: SignedDuration::from_secs(1),
        room_poll: SignedDuration::from_secs(1),
        prepare: None,
        max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
    }
}

pub fn left_running_under_systemd(harness: &Harness, job: jobs::JobId, refused: &str) {
    for part in [
        &format!("job {job}"),
        "started under the job runner systemd",
        "Set job_runner = \"systemd\"",
    ] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    let job = jobs::load_job(&harness.sql(), job).unwrap();
    assert_eq!(job.state, machines::job::State::Running);
    assert!(harness.os.stops().is_empty());
}

pub fn started_jobs(
    store: &mut Store,
    os: &Scripted,
    clock: &VirtualClock,
    state_dir: &Path,
    (unit, attempt, effect): (tracker::UnitId, u32, i64),
    names: &[String],
) -> Vec<jobs::JobId> {
    let scope = lane::session_scope(store, state_dir, unit, attempt, effect).unwrap();
    let env = BTreeMap::from([(String::from("PATH"), String::from("/usr/bin"))]);
    let mut runner = lane::CheckRunner {
        inside_hold: None,
        store,
        os,
        clock,
        state_dir,
        passed_env: &env,
        memory_reserve: 0,
        slot_limits: const { &std::collections::BTreeMap::new() },
        machine_file: None,
        stop_timeout: std::time::Duration::from_secs(10),
        poll: SignedDuration::from_secs(1),
        room_poll: SignedDuration::from_secs(1),
        prepare: None,
        max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
    };
    names
        .iter()
        .map(|name| {
            scope
                .start_job(
                    &mut runner,
                    name,
                    SignedDuration::ZERO,
                    &mut lane::Unanswered::new(),
                )
                .unwrap()
                .job()
                .unwrap()
        })
        .collect()
}

pub fn ran_checks(
    store: &mut Store,
    os: &Scripted,
    clock: &VirtualClock,
    state_dir: &Path,
    (unit, attempt, effect): (tracker::UnitId, u32, i64),
    names: &[String],
) -> Vec<lane::CheckRun> {
    let scope = lane::session_scope(store, state_dir, unit, attempt, effect).unwrap();
    let env = BTreeMap::from([(String::from("PATH"), String::from("/usr/bin"))]);
    let mut runner = lane::CheckRunner {
        inside_hold: None,
        store,
        os,
        clock,
        state_dir,
        passed_env: &env,
        memory_reserve: 0,
        slot_limits: const { &std::collections::BTreeMap::new() },
        machine_file: None,
        stop_timeout: std::time::Duration::from_secs(10),
        poll: SignedDuration::from_secs(1),
        room_poll: SignedDuration::from_secs(1),
        prepare: None,
        max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
    };
    let mut unanswered = lane::Unanswered::new();
    names
        .iter()
        .map(|name| {
            scope
                .run_check(
                    &mut runner,
                    &lane::RunAsk {
                        check: name.clone(),
                        wait: SignedDuration::from_mins(5),
                        restart: lane::Restart::WhenFilesChanged,
                    },
                    &mut unanswered,
                )
                .unwrap()
        })
        .collect()
}

fn act(plan: &SessionPlan, spec: &JobSpec, acting: &Acting<'_>) {
    let db = acting.db;
    let now = acting.clock.now();
    for args in &plan.git_first {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        git(&spec.dir, &args);
    }
    if let Some(greeting) = &plan.greeting {
        std::fs::write(spec.dir.join(GREETING), greeting).unwrap();
    }
    for (file, content) in &plan.writes {
        let path = spec.dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    for (from, to) in &plan.copies {
        std::fs::copy(spec.dir.join(from), spec.dir.join(to)).unwrap();
    }
    for (from, to) in &plan.renames {
        std::fs::rename(spec.dir.join(from), spec.dir.join(to)).unwrap();
    }
    for file in &plan.removes {
        std::fs::remove_file(spec.dir.join(file)).unwrap();
    }
    std::fs::write(
        &spec.output,
        plan.output.as_deref().unwrap_or(SESSION_OUTPUT),
    )
    .unwrap();
    let var = |name: &str| spec.env[name].clone();
    for asked in &plan.asks {
        let mut store = Store::open(db, Uuid::from_u128(STORE_ID)).unwrap();
        lane::ask_owner(
            &mut store,
            tracker::UnitId(var("WF_UNIT").parse().unwrap()),
            var("WF_ATTEMPT").parse().unwrap(),
            var("WF_EFFECT").parse().unwrap(),
            asked,
            now,
        )
        .unwrap();
    }
    let session = (
        tracker::UnitId(var("WF_UNIT").parse().unwrap()),
        var("WF_ATTEMPT").parse().unwrap(),
        var("WF_EFFECT").parse().unwrap(),
    );
    if let Some(readings) = &plan.reads_what_its_prompt_names {
        for path in gathered_files_named_in(&prompt_of(spec)) {
            readings.lock().unwrap().push(Reading {
                unit: session.0.0,
                attempt: session.1,
                path: path.to_owned(),
                content: std::fs::read_to_string(spec.dir.join(path)).unwrap(),
            });
        }
    }
    if plan.recall_first {
        let mut store = Store::open(db, Uuid::from_u128(STORE_ID)).unwrap();
        tracker::Tracker::new(&mut store)
            .recall(session.0, "recalled while its reviewer read", now)
            .unwrap();
    }
    if let Some(scoped) = &plan.scoped {
        let store = Store::open(db, Uuid::from_u128(STORE_ID)).unwrap();
        let scope = lane::session_scope(&store, acting.state_dir, session.0, session.1, session.2);
        scoped
            .lock()
            .unwrap()
            .push(scope.map_err(|error| error.to_string()));
    }
    let started = if plan.starts.is_empty() {
        Vec::new()
    } else {
        started_jobs(
            &mut Store::open(db, Uuid::from_u128(STORE_ID)).unwrap(),
            acting.os,
            acting.clock,
            acting.state_dir,
            session,
            &plan.starts,
        )
    };
    if !plan.runs_checks.is_empty() {
        let answers = ran_checks(
            &mut Store::open(db, Uuid::from_u128(STORE_ID)).unwrap(),
            acting.os,
            acting.clock,
            acting.state_dir,
            session,
            &plan.runs_checks,
        );
        acting.answers.lock().unwrap().extend(answers);
    }
    for (file, content) in &plan.writes_after_checks {
        std::fs::write(spec.dir.join(file), content).unwrap();
    }
    if let Some(report) = &plan.waits {
        let mut store = Store::open(db, Uuid::from_u128(STORE_ID)).unwrap();
        lane::submit_waits(
            &mut store, session.0, session.1, session.2, started[0], report, now,
        )
        .unwrap();
    }
    if !plan.finds.is_empty() {
        let mut store = Store::open(db, Uuid::from_u128(STORE_ID)).unwrap();
        lane::submit_fix(
            &mut store,
            session.0,
            session.1,
            session.2,
            &plan.finds,
            now,
        )
        .unwrap();
    }
    for (outcome, report) in &plan.submits {
        let mut store = Store::open(db, Uuid::from_u128(STORE_ID)).unwrap();
        submit_until_taken(&mut store, session, (*outcome, report), now);
    }
}

fn submit_until_taken(
    store: &mut Store,
    (unit, attempt, effect): (tracker::UnitId, u32, i64),
    (outcome, report): (Submitted, &str),
    now: Timestamp,
) {
    let mut submits = || lane::submit(store, unit, attempt, effect, outcome, report, now);
    match submits() {
        Err(lane::Error::AskedToCallFirst { .. }) => submits(),
        other => other,
    }
    .unwrap();
}

fn check_acts(spec: &JobSpec, checks: &Mutex<BTreeMap<String, CheckBehaviour>>) -> Vec<Observed> {
    let command = spec.command.join(" ");
    if command == "check-greeting" {
        let greeting = std::fs::read_to_string(spec.dir.join(GREETING)).unwrap();
        return if greeting == "hello, world" {
            std::fs::write(&spec.output, "greeting ok\n").unwrap();
            vec![exited(0)]
        } else {
            std::fs::write(
                &spec.output,
                format!("expected \"hello, world\", found {greeting:?}\n"),
            )
            .unwrap();
            vec![exited(1)]
        };
    }
    if command == "noisy" {
        let mut text = "a".repeat(5000);
        text.push_str("THE END\n");
        std::fs::write(&spec.output, text).unwrap();
        return vec![exited(1)];
    }
    let behave = checks
        .lock()
        .unwrap()
        .get(&command)
        .cloned()
        .unwrap_or_else(|| panic!("no check planned for {command}"));
    behave(spec)
}

pub fn ask(prompt: &str) -> Ask {
    Ask {
        prompt: prompt.to_owned(),
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: vec![run_check("tests", "cargo test")],
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    }
}

pub fn run_check(name: &str, command: &str) -> RunCheck {
    RunCheck {
        name: name.to_owned(),
        command: command.split(' ').map(String::from).collect(),
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}

pub fn check(name: &str, command: &str) -> Check {
    Check::Run(run_check(name, command))
}

pub fn greeting_checks() -> Vec<Check> {
    vec![check("greeting", "check-greeting")]
}

pub fn outcome_of(said: Said) -> Result<Outcome, Said> {
    match said {
        Said::Cant { why, .. } => Ok(Outcome::Cant { why }),
        Said::Needs { question, .. } => Ok(Outcome::Needs { question }),
        Said::HandsBack { why, .. } => Ok(Outcome::HandedBack { why }),
        Said::Silent => Ok(Outcome::HandedBack {
            why: String::from("the session ended without a word"),
        }),
        Said::Lost { how } => Ok(Outcome::HandedBack { why: how }),
        Said::Waits { job, report, .. } => Ok(Outcome::HandedBack {
            why: format!(
                "waits on job {}, which this program does not wait for: {report}",
                job.job
            ),
        }),
        done @ Said::Done { .. } => Err(done),
    }
}

pub fn greeting_only() -> Check {
    Check::may_change([GREETING]).unwrap()
}

pub fn gate_within_greeting() -> Vec<Check> {
    let mut gate = vec![greeting_only()];
    gate.extend(greeting_checks());
    gate
}

pub fn fix_and_gate(
    cx: &mut lane::Cx<'_>,
    unit: &Unit,
) -> Result<Result<(Workspace, Checked), Outcome>, Stop> {
    fix_and_gate_with(cx, unit, &greeting_checks())
}

pub fn fix_and_gate_with(
    cx: &mut lane::Cx<'_>,
    unit: &Unit,
    gate: &[Check],
) -> Result<Result<(Workspace, Checked), Outcome>, Stop> {
    asked_and_gate_with(cx, &ask(&unit.body), gate)
}

pub fn asked_and_gate_with(
    cx: &mut lane::Cx<'_>,
    asked: &Ask,
    gate: &[Check],
) -> Result<Result<(Workspace, Checked), Outcome>, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, asked)?;
    let candidate = match outcome_of(said) {
        Ok(outcome) => return Ok(Err(outcome)),
        Err(Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    Ok(match cx.check(&workspace, &candidate, gate)? {
        Verdict::Pass(checked) => Ok((workspace, checked)),
        Verdict::Fail(findings) => Err(Outcome::HandedBack {
            why: findings.output_tail,
        }),
        Verdict::NoVerdict { why, .. } => Err(Outcome::Cant { why }),
    })
}

pub fn outcome_of_land(landed: Result<Landed, Refusal>) -> Outcome {
    match landed {
        Ok(landed) => Outcome::Landed(landed),
        Err(refusal) => Outcome::HandedBack {
            why: format!("{refusal:?}"),
        },
    }
}

pub fn fix_and_check(cx: &mut lane::Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => Ok(outcome_of_land(cx.land(&workspace, checked, &[])?)),
        Err(outcome) => Ok(outcome),
    }
}

pub fn fix_and_land(cx: &mut lane::Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => {
            let mut landing = greeting_checks();
            landing.push(check("suite", "suite"));
            Ok(outcome_of_land(cx.land(&workspace, checked, &landing)?))
        }
        Err(outcome) => Ok(outcome),
    }
}

pub fn fix_and_hand_back(cx: &mut lane::Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((_, checked)) => Ok(Outcome::HandedBack {
            why: format!("checked {}, landing comes later", checked.commit()),
        }),
        Err(outcome) => Ok(outcome),
    }
}

pub fn remote_head(harness: &Harness) -> String {
    if let Ok(head) = std::fs::read_to_string(harness.origin.join("refs/heads/main")) {
        return head.trim_end().to_owned();
    }
    git(&harness.origin, &["rev-parse", "main"])
}

pub fn remote_file(harness: &Harness, file: &str) -> String {
    git(&harness.origin, &["show", &format!("main:{file}")])
}

pub fn commits_straight_to(
    repository: &Path,
    branch: &str,
    from: &str,
    file: &str,
    content: &str,
) -> String {
    let change = changed_to(file, content);
    imports_commit(repository, branch, from, file, &change)
}

fn changed_to(file: &str, content: &str) -> String {
    format!(
        "M 100644 inline {file}\ndata {}\n{content}\n",
        content.len()
    )
}

fn imports_commit(
    repository: &Path,
    branch: &str,
    from: &str,
    message: &str,
    change: &str,
) -> String {
    let mut import = Command::new("git")
        .args(["-c", "fastimport.unpackLimit=0"])
        .args(["fast-import", "--quiet", "--force"])
        .current_dir(repository)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let commit = format!(
        "commit refs/heads/{branch}\nmark :1\ncommitter test <test@localhost> {} +0000\ndata {}\n{message}\nfrom {from}\n{change}get-mark :1\n",
        start().as_second(),
        message.len(),
    );
    let mut stdin = import.stdin.take().unwrap();
    stdin.write_all(commit.as_bytes()).unwrap();
    drop(stdin);
    let output = import.wait_with_output().unwrap();
    assert!(output.status.success(), "git fast-import: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub fn push_elsewhere(origin: &Path, file: &str, content: &str) {
    push_change_elsewhere(origin, file, &changed_to(file, content));
}

pub fn push_deletion_elsewhere(origin: &Path, file: &str) {
    push_change_elsewhere(origin, file, &format!("D {file}\n"));
}

pub fn takes_the_next_push_and_never_answers(origin: &Path) {
    takes_the_next_push_then(origin, "");
}

pub fn takes_the_next_push_and_goes_away(origin: &Path, to: &Path) {
    let away = format!("mv -- '{}' '{}'\n", origin.display(), to.display());
    takes_the_next_push_then(origin, &away);
}

fn takes_the_next_push_then(origin: &Path, then: &str) {
    let hooks = origin.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    os::write_program(
        hooks.join("reference-transaction"),
        format!("#!/bin/sh\n[ \"$1\" = committed ] || exit 0\nrm -- \"$0\"\n{then}kill -9 $PPID\n"),
    )
    .unwrap();
}

pub fn cloned_elsewhere(origin: &Path) -> PathBuf {
    let clone = origin.with_file_name("elsewhere");
    if !clone.exists() {
        let from = origin.to_str().unwrap();
        git(
            origin.parent().unwrap(),
            &["clone", "-q", from, "elsewhere"],
        );
    }
    clone
}

fn push_change_elsewhere(origin: &Path, file: &str, change: &str) {
    let message = format!("elsewhere: {file}");
    imports_commit(origin, "main", "refs/heads/main^0", &message, change);
}

pub struct PanicAt {
    pub inner: Arc<VirtualClock>,
    pub calls: AtomicU32,
    pub at: Option<u32>,
}

pub const CRASH: &str = "the lane was killed here";

impl Clock for PanicAt {
    fn now(&self) -> Timestamp {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        match self.at {
            Some(at) if at == call => std::panic::panic_any(CRASH),
            Some(_) => {}
            None => crash_points::pass_a_clock_read(&self.inner),
        }
        self.inner.now()
    }

    fn awake(&self) -> SignedDuration {
        self.inner.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        self.inner.sleep(duration);
    }
}

pub fn quiet_crashes() {
    test_log::keep_every_line();
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let loud = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if info.payload().downcast_ref::<&str>() != Some(&CRASH) {
                loud(info);
            }
        }));
    });
}

pub struct PanicsOnce<W> {
    pub inner: W,
    pub armed: AtomicBool,
}

impl<W: Worker> Worker for PanicsOnce<W> {
    fn provider(&self) -> &str {
        self.inner.provider()
    }
    fn asked_model<'a>(&'a self, choice: &'a lane::WorkerChoice) -> Option<&'a str> {
        self.inner.asked_model(choice)
    }
    fn asked_effort(&self, choice: &lane::WorkerChoice) -> Option<lane::Effort> {
        self.inner.asked_effort(choice)
    }
    fn asked_permission_mode(&self, choice: &lane::WorkerChoice) -> Option<lane::PermissionMode> {
        self.inner.asked_permission_mode(choice)
    }
    fn leaves_permission_mode_to_wf(&self) -> bool {
        self.inner.leaves_permission_mode_to_wf()
    }
    fn command(&self, prompt: &str, env: &SessionEnv) -> Result<Vec<String>, String> {
        if self.armed.swap(false, Ordering::SeqCst) {
            panic!("the lane died after the step was written and before its job started");
        }
        self.inner.command(prompt, env)
    }

    fn read(&self, output: &Path) -> Transcript {
        self.inner.read(output)
    }
}

pub fn effects(harness: &Harness) -> Vec<(i64, i64, String, bool)> {
    harness
        .sql()
        .prepare("SELECT attempt, seq, kind, result IS NOT NULL FROM effect ORDER BY id")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

pub fn journaled_without(harness: &Harness, kind: &str, field: &str) -> usize {
    let sql = harness.sql();
    let ends_once: String = sql
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name = 'effect_ends_once'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    sql.execute_batch("DROP TRIGGER effect_ends_once").unwrap();
    let changed = sql
        .execute(
            "UPDATE effect SET result = json_remove(result, ?2)
             WHERE kind = ?1 AND json_type(result, ?2) IS NOT NULL",
            [kind, field],
        )
        .unwrap();
    sql.execute_batch(&ends_once).unwrap();
    changed
}

pub const FAILED_THEN_TALKED: [&str; 2] =
    ["tests::greets", "expected a comma between hello and world"];

pub fn and_more(lines: std::ops::Range<usize>) -> String {
    lines.map(|line| format!("{line} and more\n")).collect()
}

pub fn fails_then_talks_for_50_kb(spec: &JobSpec) -> Vec<Observed> {
    let [test, message] = FAILED_THEN_TALKED;
    let output = format!(
        "running 1 test\ntest {test} ... FAILED\n\nfailures:\n\n---- {test} stdout ----\n\nthread '{test}' (7) panicked at src/lib.rs:7:9:\n{message}\n\n\nfailures:\n    {test}\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\n{}",
        and_more(0..6_000)
    );
    std::fs::write(&spec.output, output).unwrap();
    vec![exited(1)]
}

pub fn starts_of(harness: &Harness, program: &str) -> Vec<JobSpec> {
    harness
        .os
        .starts()
        .into_iter()
        .filter(|spec| spec.command.first().map(String::as_str) == Some(program))
        .collect()
}

pub type Fields = BTreeMap<String, String>;

#[derive(Clone, Default)]
pub struct Capture(pub Arc<Mutex<Vec<(String, Fields)>>>);

impl Capture {
    pub fn named(&self, name: &str) -> Vec<Fields> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(seen, _)| seen == name)
            .map(|(_, fields)| fields.clone())
            .collect()
    }
}

struct FieldVisitor<'a>(&'a mut Fields);

impl Visit for FieldVisitor<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }
}

struct SpanFields(Fields);

impl<S> Layer<S> for Capture
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        ctx: Context<'_, S>,
    ) {
        let mut fields = Fields::new();
        attrs.record(&mut FieldVisitor(&mut fields));
        if let Some(span) = ctx.span(id) {
            span.extensions_mut().insert(SpanFields(fields));
        }
    }

    fn on_event(&self, event: &tracing::Event<'_>, ctx: Context<'_, S>) {
        let mut fields = Fields::new();
        event.record(&mut FieldVisitor(&mut fields));
        if let Some(span) = ctx.event_span(event) {
            fields.insert(String::from("span"), span.name().to_owned());
            if let Some(SpanFields(spanned)) = span.extensions().get::<SpanFields>() {
                for (name, value) in spanned {
                    fields.insert(format!("span.{name}"), value.clone());
                }
            }
        }
        self.0
            .lock()
            .unwrap()
            .push((event.metadata().name().to_owned(), fields));
    }
}

pub fn captured<T>(work: impl FnOnce() -> T) -> (T, Capture) {
    let capture = Capture::default();
    let value = captured_by(&capture, work);
    (value, capture)
}

pub fn captured_by<T>(capture: &Capture, work: impl FnOnce() -> T) -> T {
    test_log::captured_by(capture.clone(), work)
}

pub struct KilledAfter<F>(pub F);

impl<S, F> Layer<S> for KilledAfter<F>
where
    S: tracing::Subscriber,
    F: Fn(&str) -> bool + Send + Sync + 'static,
{
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        if !matches!(event.metadata().name(), "git.run" | "gh.run") {
            return;
        }
        let mut fields = Fields::new();
        event.record(&mut FieldVisitor(&mut fields));
        if (self.0)(&fields["args"]) {
            std::panic::panic_any(CRASH);
        }
    }
}

pub fn killed_after(
    command: impl Fn(&str) -> bool + Send + Sync + 'static,
    work: impl FnOnce(),
) -> bool {
    quiet_crashes();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        test_log::captured_by(KilledAfter(command), work)
    }))
    .is_err()
}

pub fn after_each_command<T>(
    seen: impl Fn(&str) + Send + Sync + 'static,
    work: impl FnOnce() -> T,
) -> T {
    let never_kills = KilledAfter(move |command: &str| {
        seen(command);
        false
    });
    test_log::captured_by(never_kills, work)
}

pub fn tidy_with_a_job_to_stop_while(harness: &Harness, meanwhile: impl FnOnce()) -> lane::Tidied {
    let (looked, has_looked) = std::sync::mpsc::channel();
    let (go, may_go) = std::sync::mpsc::channel::<()>();
    let may_go = Mutex::new(may_go);
    harness.os.on_stop(move |_| {
        looked.send(()).unwrap();
        may_go.lock().unwrap().recv().unwrap();
        Some(Observed::Absent)
    });
    std::thread::scope(|scope| {
        let go = go;
        let tidying = scope.spawn(|| {
            let mut store = harness.store();
            lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap()
        });
        has_looked
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("give tidy a job to stop: this runs what happens meanwhile at that stop, once tidy has read the units");
        meanwhile();
        go.send(()).unwrap();
        tidying.join().unwrap()
    })
}

pub fn landing_checks() -> Vec<Check> {
    let mut checks = greeting_checks();
    checks.push(check("suite", "suite"));
    checks
}

pub fn fix_within_greeting_and_check(cx: &mut lane::Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate_with(cx, unit, &gate_within_greeting())? {
        Ok((workspace, checked)) => Ok(outcome_of_land(cx.land(&workspace, checked, &[])?)),
        Err(outcome) => Ok(outcome),
    }
}

pub fn fix_within_greeting_and_hand_off(
    cx: &mut lane::Cx<'_>,
    unit: &Unit,
) -> Result<Outcome, Stop> {
    match fix_and_gate_with(cx, unit, &gate_within_greeting())? {
        Ok((workspace, checked)) => Ok(Outcome::HandedOff(cx.hand_off(
            &workspace,
            checked,
            &landing_checks(),
        )?)),
        Err(outcome) => Ok(outcome),
    }
}

pub fn fix_and_hand_off(cx: &mut lane::Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => Ok(Outcome::HandedOff(cx.hand_off(
            &workspace,
            checked,
            &landing_checks(),
        )?)),
        Err(outcome) => Ok(outcome),
    }
}

pub fn ref_of(harness: &Harness, name: &str) -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", name])
        .current_dir(&harness.root)
        .output()
        .unwrap();
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).unwrap().trim().to_owned())
}

pub fn fixes_and_writes(file: &str) -> SessionPlan {
    SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(file, file)
    }
}

pub const SESSION_HOLDER: &str = "t3-thread-test";
pub const SESSION_BRANCH: &str = "t3/session";
pub const WEEK: SignedDuration = SignedDuration::from_hours(24 * 7);

pub const STAGED: &str = "staged.txt";
pub const UNSTAGED: &str = "notes.txt";
pub const UNTRACKED: &str = "scratch.txt";

#[derive(Debug, PartialEq, Eq)]
pub struct Checkout {
    path: PathBuf,
    branch: String,
    head: String,
    index: String,
    status: String,
    files: Vec<(String, String)>,
}

impl Checkout {
    pub fn dirtied(path: &Path) -> Checkout {
        std::fs::write(path.join(UNSTAGED), "tracked\n").unwrap();
        git(path, &["add", UNSTAGED]);
        git(path, &["commit", "-q", "-m", "the owner's own commit"]);
        std::fs::write(path.join(UNSTAGED), "changed, not staged\n").unwrap();
        std::fs::write(path.join(STAGED), "staged, not committed\n").unwrap();
        git(path, &["add", STAGED]);
        std::fs::write(path.join(UNTRACKED), "never added\n").unwrap();
        Checkout::of(path)
    }

    pub fn of(path: &Path) -> Checkout {
        let files = [GREETING, STAGED, UNSTAGED, UNTRACKED]
            .iter()
            .map(|name| {
                (
                    (*name).to_owned(),
                    std::fs::read_to_string(path.join(name)).unwrap_or_default(),
                )
            })
            .collect();
        Checkout {
            path: path.to_path_buf(),
            branch: git(path, &["rev-parse", "--abbrev-ref", "HEAD"]),
            head: git(path, &["rev-parse", "HEAD"]),
            index: git(path, &["ls-files", "--stage"]),
            status: git(path, &["status", "--porcelain"]),
            files,
        }
    }

    pub fn unchanged(&self) {
        assert_eq!(
            &Checkout::of(&self.path),
            self,
            "the owner's checkout changed"
        );
    }
}

pub enum Answer {
    Writes(&'static str),
    Says(Submitted),
    WaitsOn(&'static str),
}

impl Harness {
    pub fn owners_session(&self) -> lane::TakenBy {
        let checkout = self.dir.path().join("session");
        git(
            &self.root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                SESSION_BRANCH,
                checkout.to_str().unwrap(),
                "origin/main",
            ],
        );
        lane::TakenBy {
            holder: String::from(SESSION_HOLDER),
            checkout,
            ids: lane::SessionIds {
                session: Some(String::from("claude-test")),
                thread: Some(String::from("test")),
                codex_thread: None,
                parent: None,
                t3_home: None,
                claude_projects: None,
            },
            handover: Arc::new(lane::Handover::new()),
        }
    }

    pub fn take(&self, id: tracker::UnitId) -> Claim {
        Tracker::new(&mut self.store())
            .take_unit(id, SESSION_HOLDER, WEEK, self.clock.now())
            .unwrap()
            .unwrap()
    }

    pub fn session_answers(&self, taken: &lane::TakenBy, answers: Vec<Answer>) {
        let handover = taken.handover.clone();
        let db = self.db.clone();
        let os = Arc::downgrade(&self.os);
        let clock = Arc::downgrade(&self.clock);
        let state_dir = self.state_dir.clone();
        let answers = Mutex::new(VecDeque::from(answers));
        let answered = Mutex::new(std::collections::BTreeSet::new());
        self.clock.on_sleep(move |now| {
            let lane::Handing::Prompt(prompted) = handover.now() else {
                return;
            };
            if !answered.lock().unwrap().insert(prompted.effect) {
                return;
            }
            let mut answers = answers.lock().unwrap();
            loop {
                match answers.pop_front() {
                    Some(Answer::Writes(greeting)) => {
                        std::fs::write(prompted.workspace.join(GREETING), greeting).unwrap();
                        git(
                            &prompted.workspace,
                            &["commit", "-q", "-a", "-m", "the session's work"],
                        );
                    }
                    Some(Answer::Says(outcome)) => {
                        let mut store = Store::open(&db, Uuid::from_u128(STORE_ID)).unwrap();
                        submit_until_taken(
                            &mut store,
                            (prompted.unit.id, prompted.attempt, prompted.effect),
                            (outcome, "the owner's session says so"),
                            now,
                        );
                        return;
                    }
                    Some(Answer::WaitsOn(job)) => {
                        let mut store = Store::open(&db, Uuid::from_u128(STORE_ID)).unwrap();
                        let session = (prompted.unit.id, prompted.attempt, prompted.effect);
                        let started = started_jobs(
                            &mut store,
                            &os.upgrade().unwrap(),
                            &clock.upgrade().unwrap(),
                            &state_dir,
                            session,
                            &[job.to_owned()],
                        );
                        lane::submit_waits(
                            &mut store,
                            session.0,
                            session.1,
                            session.2,
                            started[0],
                            "the owner's session reads the result when it ends",
                            now,
                        )
                        .unwrap();
                        return;
                    }
                    None => panic!("no answer planned for {:?}", prompted.prompt),
                }
            }
        });
    }
}

pub fn path_only() -> BTreeMap<String, String> {
    BTreeMap::from([(String::from("PATH"), String::from("/usr/bin"))])
}

pub const DROPPED: &str = "dropped.txt";

pub fn lands_what_will_be_dropped(harness: &Harness) -> String {
    push_elsewhere(&harness.origin, DROPPED, "a bad landing");
    remote_head(harness)
}

pub fn moves_the_branch_back(origin: &Path) {
    git(origin, &["update-ref", "refs/heads/main", "main~1"]);
}

pub fn remote_holds(harness: &Harness, file: &str) -> bool {
    git(&harness.origin, &["ls-tree", "--name-only", "main"])
        .lines()
        .any(|name| name == file)
}

pub fn stuck_for(harness: &Harness, id: tracker::UnitId, dropped: &str) -> String {
    let (unit, events) = Tracker::new(&mut harness.store()).show(id).unwrap();
    let why = events.last().unwrap().note.clone();
    assert_eq!(unit.state.to_string(), "stuck", "{why}");
    assert!(why.contains(dropped), "{why}");
    assert!(!remote_holds(harness, DROPPED));
    why
}

pub fn owner_runs(why: &str, after: &str) -> (String, std::process::Output) {
    let (_, commands) = why.split_once(after).unwrap();
    let commands = commands.split("\n\n").next().unwrap();
    let ran = Command::new("sh")
        .args(["-ec", commands])
        .envs([
            ("GIT_COMMITTER_NAME", "owner"),
            ("GIT_COMMITTER_EMAIL", "o@localhost"),
        ])
        .output()
        .unwrap();
    (commands.to_owned(), ran)
}

pub fn owner_runs_and_requeues(harness: &Harness, id: tracker::UnitId, why: &str, after: &str) {
    let (commands, ran) = owner_runs(why, after);
    assert!(ran.status.success(), "{commands}\n{ran:?}");
    Tracker::new(&mut harness.store())
        .requeue(id, "ran the commands", harness.clock.now())
        .unwrap();
}

pub const KEEPS_ITS_OWN: &str = "look over the result:\n";
pub const ADDS_WHAT_WAS_PUSHED_SINCE: &str = "and finish, run these and requeue the unit:\n";
pub const LETS_THROUGH: &str = "nothing dropped later:\n";

pub fn open_session(harness: &Harness, claim: &Claim, ask: &Ask) -> i64 {
    let sql = harness.sql();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         SELECT ?1, ?2, COALESCE(MAX(seq) + 1, 0), 'session', ?3, 0 FROM effect WHERE unit = ?1 AND attempt = ?2",
        rusqlite::params![claim.unit.id.0, claim.attempt, serde_json::to_string(ask).unwrap()],
    )
    .unwrap();
    sql.last_insert_rowid()
}

pub fn dying_before_the_result<T>(harness: &Harness, step: impl FnOnce() -> T) -> T {
    let run = |sql: &str| harness.sql().execute_batch(sql).unwrap();
    run(
        "CREATE TRIGGER dies_before_the_result BEFORE UPDATE OF result ON effect
         BEGIN SELECT RAISE(ABORT, 'died before the result'); END",
    );
    let died = step();
    run("DROP TRIGGER dies_before_the_result");
    died
}
