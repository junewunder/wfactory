#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{
    CheckRun, CheckRunner, Clock, Cx, FinishedCheck, Judged, Keyed, RunAsk, RunCheck, SessionScope,
    Unanswered,
};
use os::{JobSpec, Observed};
use store::Store;
use support::{Harness, SessionPlan, exited, run_check, starts_of};
use tracker::Claim;

const READS_TXT: &str = "reads-txt";

type Seen<T> = Arc<Mutex<Vec<T>>>;

fn keyed(name: &str, command: &str, reads: &[&str]) -> RunCheck {
    RunCheck {
        keyed: Some(Keyed::reads(reads.iter().copied()).unwrap()),
        ..run_check(name, command)
    }
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut left = vec![dir.to_path_buf()];
    while let Some(at) = left.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                left.push(path);
            } else {
                found.push(
                    path.strip_prefix(dir)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    found.sort();
    found
}

fn path_only() -> BTreeMap<String, String> {
    BTreeMap::from([(String::from("PATH"), String::from("/usr/bin"))])
}

struct Session {
    claim: Claim,
    workspace: PathBuf,
    effect: i64,
}

fn open_session(harness: &Harness, may_run: Vec<RunCheck>) -> Session {
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let workspace = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        cx.workspace().unwrap().path
    };
    let ask = lane::Ask {
        may_run,
        ..support::ask("fix it")
    };
    let sql = harness.sql();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         SELECT ?1, ?2, COALESCE(MAX(seq) + 1, 0), 'session', ?3, 0 FROM effect WHERE unit = ?1 AND attempt = ?2",
        rusqlite::params![claim.unit.id.0, claim.attempt, serde_json::to_string(&ask).unwrap()],
    )
    .unwrap();
    Session {
        claim,
        workspace,
        effect: sql.last_insert_rowid(),
    }
}

fn end_session(harness: &Harness, session: &Session) {
    harness
        .sql()
        .execute(
            "UPDATE effect SET result = '{}', ended_at = 0 WHERE id = ?1",
            [session.effect],
        )
        .unwrap();
}

fn scope(harness: &Harness, store: &Store, session: &Session) -> SessionScope {
    lane::session_scope(
        store,
        &harness.state_dir,
        session.claim.unit.id,
        session.claim.attempt,
        session.effect,
    )
    .unwrap()
}

struct Asked<'a> {
    check: &'a str,
    wait: SignedDuration,
    restart: bool,
    prepare: Option<lane::Prepare>,
}

impl Asked<'_> {
    fn of(check: &str) -> Asked<'_> {
        Asked {
            check,
            wait: SignedDuration::from_secs(60),
            restart: false,
            prepare: None,
        }
    }
}

fn run(
    harness: &Harness,
    session: &Session,
    asked: &Asked<'_>,
    unanswered: &mut Unanswered,
) -> CheckRun {
    run_under(&*harness.os, harness, session, asked, unanswered).unwrap()
}

fn refused_under_the_supervisor(harness: &Harness, session: &Session, asked: &Asked<'_>) -> String {
    let supervisor = test_services::Scripted::called(os::JOB_SUPERVISOR);
    run_under(&supervisor, harness, session, asked, &mut Unanswered::new())
        .unwrap_err()
        .to_string()
}

fn run_under(
    os: &dyn os::Os,
    harness: &Harness,
    session: &Session,
    asked: &Asked<'_>,
    unanswered: &mut Unanswered,
) -> Result<CheckRun, lane::Error> {
    let mut store = harness.store();
    let scope = scope(harness, &store, session);
    let env = path_only();
    let mut runner = CheckRunner {
        inside_hold: None,
        store: &mut store,
        os,
        clock: &*harness.clock,
        state_dir: &harness.state_dir,
        passed_env: &env,
        memory_reserve: 0,
        slot_limits: const { &std::collections::BTreeMap::new() },
        machine_file: None,
        stop_timeout: std::time::Duration::from_secs(10),
        poll: SignedDuration::from_secs(1),
        room_poll: SignedDuration::from_secs(1),
        prepare: asked.prepare,
        max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
    };
    scope.run_check(
        &mut runner,
        &RunAsk {
            check: String::from(asked.check),
            wait: asked.wait,
            restart: asked.restart.then_some(true).into(),
        },
        unanswered,
    )
}

fn passed(answer: &CheckRun) -> bool {
    matches!(
        answer,
        CheckRun::Ended(FinishedCheck {
            judged: Judged::Pass,
            ..
        })
    )
}

fn session_places(harness: &Harness) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(harness.state_dir.join(lane::KEYED_DIR)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("session-"))
        .collect();
    names.sort();
    names
}

#[test]
fn a_sessions_keyed_check_runs_in_a_tree_of_its_work_tree_as_it_stands_and_writes_no_step() {
    let harness = Harness::new();
    let seen: Seen<(PathBuf, Vec<String>, String)> = Arc::default();
    let kept = seen.clone();
    harness.check_does(READS_TXT, move |spec: &JobSpec| {
        kept.lock().unwrap().push((
            spec.dir.clone(),
            files_in(&spec.dir),
            std::fs::read_to_string(spec.dir.join("greeting.txt")).unwrap(),
        ));
        vec![exited(0)]
    });
    let session = open_session(&harness, vec![keyed("text", READS_TXT, &["*.txt"])]);
    std::fs::write(session.workspace.join("greeting.txt"), "not committed").unwrap();
    std::fs::write(session.workspace.join("new.txt"), "untracked").unwrap();
    std::fs::write(session.workspace.join("._new.txt"), "sidecar").unwrap();
    std::fs::write(session.workspace.join(".gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(session.workspace.join("ignored.txt"), "ignored").unwrap();
    let steps = || -> i64 {
        harness
            .sql()
            .query_row("SELECT count(*) FROM effect", [], |row| row.get(0))
            .unwrap()
    };
    let steps_before = steps();
    let answer = run(
        &harness,
        &session,
        &Asked::of("text"),
        &mut Unanswered::new(),
    );
    assert!(passed(&answer), "{answer:?}");
    let seen = seen.lock().unwrap();
    let (dir, files, greeting) = &seen[0];
    assert_eq!(
        files,
        &[String::from("greeting.txt"), String::from("new.txt")]
    );
    assert_eq!(greeting, "not committed");
    assert!(dir.starts_with(harness.state_dir.join(lane::KEYED_DIR)));
    assert!(
        !dir.exists(),
        "the tree is removed once the run is answered"
    );
    let spec = &starts_of(&harness, READS_TXT)[0];
    assert!(!spec.env.contains_key(lane::WF_UNIT));
    assert_eq!(steps(), steps_before);
}

fn marks_the_tree(tree: &lane::PrepareTree<'_>) -> Result<(), String> {
    std::fs::write(
        tree.tree.join("prepared.mark"),
        tree.kept.to_string_lossy().as_bytes(),
    )
    .map_err(|error| error.to_string())
}

#[test]
fn prepare_runs_on_a_sessions_keyed_tree_with_the_holders_kept_folder() {
    let harness = Harness::new();
    let seen: Seen<Option<String>> = Arc::default();
    let kept = seen.clone();
    harness.check_does(READS_TXT, move |spec: &JobSpec| {
        kept.lock()
            .unwrap()
            .push(std::fs::read_to_string(spec.dir.join("prepared.mark")).ok());
        vec![exited(0)]
    });
    let session = open_session(&harness, vec![keyed("text", READS_TXT, &["*.txt"])]);
    let asked = Asked {
        prepare: Some(marks_the_tree),
        ..Asked::of("text")
    };
    let answer = run(&harness, &session, &asked, &mut Unanswered::new());
    assert!(passed(&answer), "{answer:?}");
    let kept_dir = std::path::absolute(lane::kept_dir(&harness.state_dir, "lane")).unwrap();
    assert_eq!(
        seen.lock().unwrap().clone(),
        vec![Some(kept_dir.to_string_lossy().into_owned())]
    );
}

fn links_data(tree: &lane::PrepareTree<'_>) -> Result<(), String> {
    tree.link(&["data"])
}

#[test]
fn a_sessions_keyed_check_gets_a_private_copy_of_what_prepare_links() {
    let harness = Harness::new();
    support::push_elsewhere(&harness.origin, ".gitignore", "data/\n");
    std::fs::create_dir(harness.root.join("data")).unwrap();
    std::fs::write(harness.root.join("data/set"), "main").unwrap();
    harness.check_does(READS_TXT, |spec: &JobSpec| {
        let made = spec.dir.join("data/set");
        assert_eq!(std::fs::read_to_string(&made).unwrap(), "main");
        assert_eq!(made.canonicalize().unwrap(), made);
        vec![exited(0)]
    });
    let session = open_session(&harness, vec![keyed("text", READS_TXT, &["*.txt"])]);
    let asked = Asked {
        prepare: Some(links_data),
        ..Asked::of("text")
    };
    let answer = run(&harness, &session, &asked, &mut Unanswered::new());
    assert!(passed(&answer), "{answer:?}");
}

#[test]
fn a_restarted_keyed_run_check_makes_no_tree_while_the_run_it_stopped_has_not_ended() {
    let harness = Harness::new();
    harness.check_ends(
        "slow",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    let session = open_session(&harness, vec![keyed("slow", "slow", &["*.txt"])]);
    let mut unanswered = Unanswered::new();
    let quick = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("slow")
    };
    let first = run(&harness, &session, &quick, &mut unanswered);
    let CheckRun::Running { job: first_job, .. } = first else {
        panic!("{first:?}");
    };
    let tree = starts_of(&harness, "slow")[0].dir.clone();
    std::fs::write(tree.join("still-here.mark"), "").unwrap();
    let restart = Asked {
        wait: SignedDuration::from_secs(5),
        restart: true,
        ..Asked::of("slow")
    };
    let answer = run(&harness, &session, &restart, &mut unanswered);
    assert!(
        matches!(answer, CheckRun::Running { job, .. } if job == first_job),
        "{answer:?}"
    );
    assert_eq!(starts_of(&harness, "slow").len(), 1);
    assert!(tree.join("still-here.mark").exists());
    let again = run(&harness, &session, &quick, &mut Unanswered::new());
    assert!(matches!(again, CheckRun::Running { job, .. } if job == first_job));
    assert_eq!(starts_of(&harness, "slow").len(), 1);
    harness
        .os
        .set(&starts_of(&harness, "slow")[0].name, exited(143));
    let after = run(&harness, &session, &quick, &mut unanswered);
    assert!(
        matches!(after, CheckRun::Running { job, .. } if job != first_job),
        "{after:?}"
    );
    assert_eq!(starts_of(&harness, "slow").len(), 2);
    assert!(!tree.join("still-here.mark").exists());
}

#[test]
fn a_sessions_second_keyed_check_waits_until_its_first_no_longer_writes_their_kept_folder() {
    let harness = Harness::new();
    harness.check_ends(
        "slow",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    harness.check_ends(READS_TXT, vec![exited(0)]);
    let session = open_session(
        &harness,
        vec![
            keyed("slow", "slow", &["*.txt"]),
            keyed("text", READS_TXT, &["*.txt"]),
        ],
    );
    let mut unanswered = Unanswered::new();
    let quick = |check| Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of(check)
    };
    let first = run(&harness, &session, &quick("slow"), &mut unanswered);
    let CheckRun::Running { job: slow_job, .. } = first else {
        panic!("{first:?}");
    };
    std::fs::write(session.workspace.join("greeting.txt"), "edited between").unwrap();
    let waiting = run(&harness, &session, &quick("text"), &mut unanswered);
    assert!(
        matches!(&waiting, CheckRun::WaitingForKept { job, .. } if *job == slow_job),
        "{waiting:?}"
    );
    assert!(waiting.in_words().contains("kept folder"), "{waiting:?}");
    assert!(starts_of(&harness, READS_TXT).is_empty());
    harness
        .os
        .set(&starts_of(&harness, "slow")[0].name, exited(143));
    let after = run(&harness, &session, &Asked::of("text"), &mut unanswered);
    assert!(passed(&after), "{after:?}");
    assert_eq!(starts_of(&harness, READS_TXT).len(), 1);
}

#[test]
fn a_sessions_keyed_folders_go_once_its_session_is_over_and_no_run_of_it_is_left() {
    let harness = Harness::new();
    harness.check_ends(READS_TXT, vec![exited(0)]);
    harness.check_ends(
        "slow",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    let session = open_session(
        &harness,
        vec![
            keyed("text", READS_TXT, &["*.txt"]),
            keyed("slow", "slow", &["*.txt"]),
        ],
    );
    let mut unanswered = Unanswered::new();
    assert!(passed(&run(
        &harness,
        &session,
        &Asked::of("text"),
        &mut unanswered
    )));
    let slow = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("slow")
    };
    run(&harness, &session, &slow, &mut unanswered);
    assert_eq!(session_places(&harness).len(), 2);
    let tidy = || {
        let mut store = harness.store();
        lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap()
    };
    tidy();
    assert_eq!(session_places(&harness).len(), 2, "the session is open");
    end_session(&harness, &session);
    tidy();
    let left = session_places(&harness);
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].ends_with(".c1.r"), "{left:?}");
    harness
        .os
        .set(&starts_of(&harness, "slow")[0].name, exited(143));
    tidy();
    assert_eq!(session_places(&harness), Vec::<String>::new());
}

#[test]
fn a_sessions_keyed_check_is_started_fenced_like_the_gates() {
    let harness = Harness::new();
    harness.check_ends(READS_TXT, vec![exited(0)]);
    let session = open_session(&harness, vec![keyed("text", READS_TXT, &["*.txt"])]);
    assert!(passed(&run(
        &harness,
        &session,
        &Asked::of("text"),
        &mut Unanswered::new()
    )));
    let spec = &starts_of(&harness, READS_TXT)[0];
    let sandbox = spec.sandbox.as_ref().expect("fenced");
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let state = std::path::absolute(&harness.state_dir).unwrap();
    assert_eq!(
        sandbox.hidden,
        vec![home, harness.root.clone(), state.clone()]
    );
    assert_eq!(sandbox.writable[0], spec.dir);
    assert_eq!(spec.env, path_only());
}

#[test]
fn a_sessions_keyed_check_that_sees_a_missing_path_is_refused_by_name() {
    let harness = Harness::new();
    let keyed: Keyed =
        serde_json::from_str(r#"{"reads":["*.txt"],"sees":["/no/such/wf-path"]}"#).unwrap();
    let check = RunCheck {
        keyed: Some(keyed),
        ..run_check("text", READS_TXT)
    };
    let session = open_session(&harness, vec![check]);
    let mut store = harness.store();
    let scope = scope(&harness, &store, &session);
    let env = path_only();
    let mut runner = CheckRunner {
        inside_hold: None,
        store: &mut store,
        os: &*harness.os,
        clock: &*harness.clock,
        state_dir: &harness.state_dir,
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
    let refused = scope
        .run_check(
            &mut runner,
            &RunAsk {
                check: String::from("text"),
                wait: SignedDuration::from_secs(1),
                restart: lane::Restart::WhenFilesChanged,
            },
            &mut Unanswered::new(),
        )
        .unwrap_err();
    assert!(
        refused.to_string().contains("/no/such/wf-path"),
        "{refused}"
    );
    assert!(starts_of(&harness, READS_TXT).is_empty());
}

fn lane_checked(harness: &Harness, check: &RunCheck, run: &str) {
    let claim = harness.claim("leave the greeting");
    harness.plan(SessionPlan::writes("notes.txt", "unread"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.passed_env = path_only();
    setup
        .passed_env
        .insert(String::from("RUN"), String::from(run));
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let lane::Said::Done { candidate, .. } =
        cx.session(&workspace, &support::ask("leave it")).unwrap()
    else {
        panic!("not done");
    };
    let verdict = cx
        .check(&workspace, &candidate, &[lane::Check::Run(check.clone())])
        .unwrap();
    assert!(matches!(verdict, lane::Verdict::Pass(_)), "{verdict:?}");
}

#[test]
fn a_file_the_lane_gives_back_after_a_sessions_run_built_another_content_into_their_kept_folder_gets_a_newer_time()
 {
    let harness = Harness::new();
    let seen: Seen<(String, jiff::Timestamp)> = Arc::default();
    let kept = seen.clone();
    harness.check_does(READS_TXT, move |spec: &JobSpec| {
        let greeting = spec.dir.join("greeting.txt");
        kept.lock().unwrap().push((
            std::fs::read_to_string(&greeting).unwrap(),
            jiff::Timestamp::try_from(std::fs::metadata(&greeting).unwrap().modified().unwrap())
                .unwrap(),
        ));
        vec![exited(0)]
    });
    let check = keyed("greeting", READS_TXT, &["greeting.txt"]);
    lane_checked(&harness, &check, "first");
    harness.clock.advance(SignedDuration::from_hours(1));
    let session = open_session(&harness, vec![check.clone()]);
    std::fs::write(session.workspace.join("greeting.txt"), "v2 in the session").unwrap();
    assert!(passed(&run(
        &harness,
        &session,
        &Asked::of("greeting"),
        &mut Unanswered::new()
    )));
    lane_checked(&harness, &check, "again, under another key");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3, "{seen:?}");
    let ((lane_v1, first), (session_v2, built), (again_v1, given)) = (&seen[0], &seen[1], &seen[2]);
    assert_eq!(lane_v1, again_v1);
    assert_eq!(session_v2, "v2 in the session");
    assert!(built > first, "{first} then {built}");
    assert!(
        given > built,
        "the session built {built}, the lane gave v1 back {given}"
    );
}

#[test]
fn a_sessions_keyed_check_that_sees_the_state_folder_is_refused_by_name() {
    let harness = Harness::new();
    let state = std::path::absolute(&harness.state_dir).unwrap();
    let keyed = Keyed::reads(["*.txt"])
        .unwrap()
        .sees([state.to_str().unwrap()])
        .unwrap();
    let check = RunCheck {
        keyed: Some(keyed),
        ..run_check("text", READS_TXT)
    };
    let session = open_session(&harness, vec![check]);
    let mut store = harness.store();
    let scope = scope(&harness, &store, &session);
    let env = path_only();
    let mut runner = CheckRunner {
        inside_hold: None,
        store: &mut store,
        os: &*harness.os,
        clock: &*harness.clock,
        state_dir: &harness.state_dir,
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
    let refused = scope
        .run_check(
            &mut runner,
            &RunAsk {
                check: String::from("text"),
                wait: SignedDuration::from_secs(1),
                restart: lane::Restart::WhenFilesChanged,
            },
            &mut Unanswered::new(),
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains(state.to_str().unwrap()), "{refused}");
    assert!(refused.contains("the state folder"), "{refused}");
    assert!(starts_of(&harness, READS_TXT).is_empty());
}

const MAKE: &str = "make-out";
const USE: &str = "use-out";

fn out_build() -> lane::Build {
    lane::Build {
        name: String::from("out"),
        command: vec![String::from(MAKE)],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: Keyed::reads(["greeting.txt"]).unwrap(),
        keeps: lane::Keeps::new(["out/**"]).unwrap(),
    }
}

fn uses_out() -> RunCheck {
    RunCheck {
        keyed: Some(
            Keyed::reads(["notes.txt"])
                .unwrap()
                .uses([out_build()])
                .unwrap(),
        ),
        ..run_check("uses out", USE)
    }
}

fn builds(harness: &Harness, then: Vec<Observed>) {
    harness.check_does(MAKE, move |spec: &JobSpec| {
        std::fs::create_dir_all(spec.dir.join("out")).unwrap();
        std::fs::write(spec.dir.join("out/lib.a"), "built").unwrap();
        then.clone()
    });
}

fn passes_if_it_finds_the_build(harness: &Harness) {
    harness.check_does(USE, |spec: &JobSpec| {
        match std::fs::read_to_string(spec.dir.join("out/lib.a")).as_deref() {
            Ok("built") => vec![exited(0)],
            _ => vec![exited(1)],
        }
    });
}

fn lane_checked_with(harness: &Harness, check: &RunCheck, clock: &dyn Clock) -> lane::Verdict {
    let claim = harness.claim("write the greeting");
    harness.plan(SessionPlan {
        writes: vec![
            (String::from("greeting.txt"), String::from("hello, world")),
            (String::from("notes.txt"), String::from("notes")),
        ],
        ..SessionPlan::writes("unused.txt", "")
    });
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.passed_env = path_only();
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let lane::Said::Done { candidate, .. } =
        cx.session(&workspace, &support::ask("write it")).unwrap()
    else {
        panic!("not done");
    };
    cx.check(&workspace, &candidate, &[lane::Check::Run(check.clone())])
        .unwrap()
}

fn session_with_the_greeting(harness: &Harness) -> Session {
    let session = open_session(harness, vec![uses_out()]);
    std::fs::write(session.workspace.join("greeting.txt"), "hello, world").unwrap();
    std::fs::write(session.workspace.join("notes.txt"), "notes").unwrap();
    session
}

#[test]
fn a_build_run_by_a_sessions_run_check_is_published_and_a_hit_for_the_gate() {
    let harness = Harness::new();
    builds(&harness, vec![exited(0)]);
    passes_if_it_finds_the_build(&harness);
    let session = session_with_the_greeting(&harness);
    let steps_before: i64 = harness
        .sql()
        .query_row("SELECT count(*) FROM effect", [], |row| row.get(0))
        .unwrap();
    let answer = run(
        &harness,
        &session,
        &Asked::of("uses out"),
        &mut Unanswered::new(),
    );
    assert!(passed(&answer), "{answer:?}");
    let steps_after: i64 = harness
        .sql()
        .query_row("SELECT count(*) FROM effect", [], |row| row.get(0))
        .unwrap();
    assert_eq!(steps_after, steps_before, "the session wrote a step");
    let made = &starts_of(&harness, MAKE)[0];
    assert!(made.sandbox.is_some(), "the session's build ran unfenced");
    let published: Vec<(String, String)> = harness
        .sql()
        .prepare("SELECT key, state FROM cache_entry")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].1, "published");
    end_session(&harness, &session);
    let verdict = lane_checked_with(&harness, &uses_out(), &*harness.clock);
    assert!(matches!(verdict, lane::Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(
        starts_of(&harness, MAKE).len(),
        1,
        "the gate built it again"
    );
    assert_eq!(starts_of(&harness, USE).len(), 2);
    let hit: bool = harness
        .sql()
        .query_row(
            "SELECT json_extract(result, '$.hit') FROM effect WHERE kind = 'build'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(hit);
}

#[test]
fn a_sessions_build_still_running_when_the_call_ends_is_answered_as_building_and_the_next_call_attaches()
 {
    let harness = Harness::new();
    builds(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    passes_if_it_finds_the_build(&harness);
    let session = session_with_the_greeting(&harness);
    let asked = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    let mut unanswered = Unanswered::new();
    let answer = run(&harness, &session, &asked, &mut unanswered);
    let CheckRun::Building { build, .. } = &answer else {
        panic!("{answer:?}");
    };
    assert_eq!(build, "out");
    assert_eq!(answer.verdict(), "building");
    assert!(
        answer
            .in_words()
            .contains("the build out it uses is still running")
    );
    assert!(
        answer
            .in_words()
            .contains(" Its command has no earlier good run. How much processor time it used "),
        "{}",
        answer.in_words()
    );
    let building = &starts_of(&harness, MAKE)[0];
    assert!(
        answer
            .in_words()
            .contains(&building.output.display().to_string()),
        "Point to the running build's log while the check is waiting"
    );
    harness.os.set(&building.name, exited(0));
    let answer = run(&harness, &session, &Asked::of("uses out"), &mut unanswered);
    assert!(passed(&answer), "{answer:?}");
    assert_eq!(starts_of(&harness, MAKE).len(), 1);
}

#[test]
fn a_lane_that_wants_a_key_a_session_is_building_waits_for_that_job_and_publishes_what_it_wrote() {
    let harness = Harness::new();
    builds(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    passes_if_it_finds_the_build(&harness);
    let session = session_with_the_greeting(&harness);
    let asked = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    let answer = run(&harness, &session, &asked, &mut Unanswered::new());
    assert!(matches!(answer, CheckRun::Building { .. }), "{answer:?}");
    let job = starts_of(&harness, MAKE)[0].name.clone();
    let os = harness.os.clone();
    let lane_clock = Arc::new(lane::VirtualClock::new(harness.clock.now()));
    lane_clock.on_sleep(move |_| os.set(&job, exited(0)));
    let verdict = lane_checked_with(&harness, &uses_out(), &*lane_clock);
    assert!(matches!(verdict, lane::Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(starts_of(&harness, MAKE).len(), 1, "one key built twice");
    let events: Vec<String> = harness
        .sql()
        .prepare("SELECT event FROM transition WHERE machine = 'entry' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(events, ["claim", "publish"]);
    let answer = run(
        &harness,
        &session,
        &Asked::of("uses out"),
        &mut Unanswered::new(),
    );
    assert!(passed(&answer), "{answer:?}");
    assert_eq!(starts_of(&harness, MAKE).len(), 1);
}

#[test]
fn a_session_that_moved_on_to_other_files_lets_go_of_the_key_its_ended_build_held() {
    let harness = Harness::new();
    builds(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    passes_if_it_finds_the_build(&harness);
    let session = session_with_the_greeting(&harness);
    let asked = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    run(&harness, &session, &asked, &mut Unanswered::new());
    let job = starts_of(&harness, MAKE)[0].name.clone();
    harness.os.set(&job, exited(0));
    std::fs::write(session.workspace.join("greeting.txt"), "hello, other").unwrap();
    builds(&harness, vec![exited(0)]);
    let answer = run(
        &harness,
        &session,
        &Asked::of("uses out"),
        &mut Unanswered::new(),
    );
    assert!(passed(&answer), "{answer:?}");
    let states: Vec<String> = harness
        .sql()
        .prepare("SELECT state FROM cache_entry ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(states, ["absent", "published"]);
}

fn builds_the_greeting(harness: &Harness) {
    harness.check_does(MAKE, |spec: &JobSpec| {
        let greeting = std::fs::read(spec.dir.join("greeting.txt")).unwrap();
        std::fs::create_dir_all(spec.dir.join("out")).unwrap();
        std::fs::write(spec.dir.join("out/lib.a"), greeting).unwrap();
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }]
    });
    harness.check_does(USE, |spec: &JobSpec| {
        match std::fs::read_to_string(spec.dir.join("out/lib.a")).as_deref() {
            Ok("hello, world") => vec![exited(0)],
            _ => vec![exited(1)],
        }
    });
}

fn ends_the_first_builds(harness: &Harness, clock: &lane::VirtualClock) -> Arc<Mutex<usize>> {
    let ending = Arc::new(Mutex::new(0));
    let os = harness.os.clone();
    let count = ending.clone();
    clock.on_sleep(move |_| {
        let first = *count.lock().unwrap();
        for spec in os
            .starts()
            .into_iter()
            .filter(|spec| spec.command.first().map(String::as_str) == Some(MAKE))
            .take(first)
        {
            os.set(&spec.name, exited(0));
        }
    });
    ending
}

fn entries_in_claim_order(harness: &Harness) -> Vec<(String, String, Option<String>)> {
    let rows: Vec<(String, String)> = harness
        .sql()
        .prepare("SELECT key, state FROM cache_entry ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    rows.into_iter()
        .map(|(key, state)| {
            let content = (state == "published").then(|| {
                std::fs::read_to_string(
                    lane::Entries::of(&harness.state_dir)
                        .entry(&key)
                        .join(lane::FILES_DIR)
                        .join("out/lib.a"),
                )
                .unwrap()
            });
            (key, state, content)
        })
        .collect()
}

fn built_then_edited_while_it_ran(harness: &Harness) -> (Session, Arc<Mutex<usize>>, String) {
    builds_the_greeting(harness);
    let ending = ends_the_first_builds(harness, &harness.clock);
    let session = session_with_the_greeting(harness);
    let at_once = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    let answer = run(harness, &session, &at_once, &mut Unanswered::new());
    assert!(matches!(answer, CheckRun::Building { .. }), "{answer:?}");
    let first = entries_in_claim_order(harness)[0].0.clone();
    std::fs::write(session.workspace.join("greeting.txt"), "hello, other").unwrap();
    *ending.lock().unwrap() = 1;
    let answer = run(
        harness,
        &session,
        &Asked::of("uses out"),
        &mut Unanswered::new(),
    );
    assert!(matches!(answer, CheckRun::Building { .. }), "{answer:?}");
    assert_eq!(starts_of(harness, MAKE).len(), 2);
    (session, ending, first)
}

fn holds_its_own_content_or_nothing(harness: &Harness, first: &str) {
    for (key, state, content) in entries_in_claim_order(harness) {
        let wanted = if key == first {
            "hello, world"
        } else {
            "hello, other"
        };
        assert!(
            content.as_deref().is_none_or(|content| content == wanted),
            "{key} is {state} holding {content:?}"
        );
    }
}

#[test]
fn a_session_that_edits_what_its_running_build_reads_never_publishes_the_first_key_with_the_second_runs_files()
 {
    let harness = Harness::new();
    let (session, ending, first) = built_then_edited_while_it_ran(&harness);
    std::fs::write(session.workspace.join("greeting.txt"), "hello, world").unwrap();
    *ending.lock().unwrap() = usize::MAX;
    let answer = run(
        &harness,
        &session,
        &Asked::of("uses out"),
        &mut Unanswered::new(),
    );
    assert!(passed(&answer), "{answer:?}");
    holds_its_own_content_or_nothing(&harness, &first);
    let found = entries_in_claim_order(&harness);
    assert_eq!(
        found[0],
        (
            first,
            String::from("published"),
            Some(String::from("hello, world"))
        )
    );
}

#[test]
fn a_lane_waiting_on_a_key_whose_session_tree_was_made_again_for_another_key_never_publishes_the_other_runs_files()
 {
    let harness = Harness::new();
    let (_session, _ending, first) = built_then_edited_while_it_ran(&harness);
    let lane_clock = lane::VirtualClock::new(harness.clock.now());
    *ends_the_first_builds(&harness, &lane_clock).lock().unwrap() = usize::MAX;
    let verdict = lane_checked_with(&harness, &uses_out(), &lane_clock);
    assert!(matches!(verdict, lane::Verdict::Pass(_)), "{verdict:?}");
    holds_its_own_content_or_nothing(&harness, &first);
    assert_eq!(
        entries_in_claim_order(&harness)[0],
        (
            first,
            String::from("published"),
            Some(String::from("hello, world"))
        )
    );
}

fn asks_the_session_otherwise(
    cx: &mut Cx<'_>,
    _unit: &tracker::Unit,
) -> Result<lane::Outcome, lane::Stop> {
    let workspace = cx.workspace()?;
    cx.gather(&workspace, "notes.md", |_| Ok::<_, String>(String::new()))?;
    Ok(lane::Outcome::Cant {
        why: String::from("the session's step was asked as another step and replayed"),
    })
}

#[test]
fn a_sessions_build_still_running_when_its_run_stops_is_stopped_with_the_other_jobs_of_its_attempt()
{
    let harness = Harness::new();
    builds(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    passes_if_it_finds_the_build(&harness);
    let session = session_with_the_greeting(&harness);
    let asked = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    let answer = run(&harness, &session, &asked, &mut Unanswered::new());
    assert!(matches!(answer, CheckRun::Building { .. }), "{answer:?}");
    let job = starts_of(&harness, MAKE)[0].name.clone();
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let settled = lane::run(&mut setup, asks_the_session_otherwise, &session.claim);
    assert!(
        matches!(
            settled.ended,
            Err(lane::Stop::FromAnotherBuild { .. } | lane::Stop::Diverged { .. })
        ),
        "{settled:?}"
    );
    assert_eq!(harness.os.stops(), vec![job]);
}

const GIB: u64 = 1 << 30;

fn needs_a_gib() -> RunCheck {
    let build = lane::Build {
        memory_needed: Some(GIB),
        ..out_build()
    };
    RunCheck {
        keyed: Some(Keyed::reads(["notes.txt"]).unwrap().uses([build]).unwrap()),
        ..run_check("uses out", USE)
    }
}

struct ClaimedAgain {
    session: Session,
    key: String,
}

fn claimed_again_with_no_room(harness: &Harness) -> ClaimedAgain {
    claimed_again_after(harness, SignedDuration::ZERO)
}

fn claimed_again_after(harness: &Harness, clock_moves: SignedDuration) -> ClaimedAgain {
    builds_the_greeting(harness);
    harness
        .os
        .set_available(os::Memory::Known { bytes: 100 * GIB });
    let session = open_session(harness, vec![needs_a_gib()]);
    std::fs::write(session.workspace.join("greeting.txt"), "hello, world").unwrap();
    std::fs::write(session.workspace.join("notes.txt"), "notes").unwrap();
    let at_once = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    let answer = run(harness, &session, &at_once, &mut Unanswered::new());
    assert!(matches!(answer, CheckRun::Building { .. }), "{answer:?}");
    let key = entries_in_claim_order(harness)[0].0.clone();
    let first_job = starts_of(harness, MAKE)[0].name.clone();
    harness.os.set(&first_job, exited(0));
    std::fs::write(session.workspace.join("greeting.txt"), "hello, other").unwrap();
    *ends_the_first_builds(harness, &harness.clock)
        .lock()
        .unwrap() = usize::MAX;
    run(
        harness,
        &session,
        &Asked::of("uses out"),
        &mut Unanswered::new(),
    );
    harness.clock.clear_on_sleep();
    let states: Vec<String> = entries_in_claim_order(harness)
        .into_iter()
        .map(|(_, state, _)| state)
        .collect();
    assert_eq!(states, ["absent", "published"]);
    harness.clock.suspend(clock_moves);
    std::fs::write(session.workspace.join("greeting.txt"), "hello, world").unwrap();
    harness.os.set_available(os::Memory::Known { bytes: 0 });
    let answer = run(harness, &session, &at_once, &mut Unanswered::new());
    assert!(
        matches!(answer, CheckRun::WaitingForRoom { .. }),
        "{answer:?}"
    );
    assert_eq!(starts_of(harness, MAKE).len(), 2);
    assert_eq!(
        builder_of_key(harness, &key),
        Some(session.effect),
        "the session did not claim its first key again"
    );
    ClaimedAgain { session, key }
}

fn builder_of_key(harness: &Harness, key: &str) -> Option<i64> {
    harness
        .sql()
        .query_row(
            "SELECT builder FROM cache_entry WHERE key = ?1 AND state = 'building'",
            [key],
            |row| row.get(0),
        )
        .ok()
}

fn session_tree(harness: &Harness) -> PathBuf {
    let places: Vec<String> = session_places(harness)
        .into_iter()
        .filter(|name| name.starts_with("session-build-"))
        .collect();
    assert_eq!(places.len(), 1, "{places:?}");
    harness
        .state_dir
        .join(lane::KEYED_DIR)
        .join(&places[0])
        .join(lane::KEYED_TREE)
}

#[test]
fn a_session_build_that_a_clock_set_back_dates_after_a_newer_claim_publishes_nothing_of_the_tree_made_again()
 {
    let harness = Harness::new();
    let again = claimed_again_after(&harness, SignedDuration::from_hours(-1));
    let tree = session_tree(&harness);
    std::fs::create_dir_all(tree.join("out")).unwrap();
    std::fs::write(tree.join("out/lib.a"), "another run's").unwrap();
    let at_once = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    let answer = run(&harness, &again.session, &at_once, &mut Unanswered::new());
    assert!(
        matches!(answer, CheckRun::WaitingForRoom { .. }),
        "{answer:?}"
    );
    let notes = entry_notes(&harness, &again.key);
    assert!(
        notes.iter().any(|(_, note)| note == lane::TREE_REMADE),
        "the tree marker stopped nothing: {notes:?}"
    );
    let found = entries_in_claim_order(&harness);
    assert_eq!(found[0].0, again.key);
    assert_ne!(found[0].1, "published", "{found:?}");
    holds_its_own_content_or_nothing(&harness, &again.key);
}

fn entry_notes(harness: &Harness, key: &str) -> Vec<(String, String)> {
    harness
        .sql()
        .prepare(
            "SELECT transition.event, transition.note FROM transition
             JOIN cache_entry ON cache_entry.id = transition.subject
             WHERE transition.machine = 'entry' AND cache_entry.key = ?1 ORDER BY transition.id",
        )
        .unwrap()
        .query_map([key], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn keeps_its_claim_until_there_is_room_and_then_builds(harness: &Harness, again: &ClaimedAgain) {
    let at_once = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    let claimed = entry_notes(harness, &again.key);
    assert_eq!(claimed.last().unwrap().0, "claim", "{claimed:?}");
    let started = starts_of(harness, MAKE).len();
    for _ in 0..2 {
        harness.clock.advance(SignedDuration::from_secs(1));
        let answer = run(harness, &again.session, &at_once, &mut Unanswered::new());
        assert!(
            matches!(answer, CheckRun::WaitingForRoom { .. }),
            "{answer:?}"
        );
        assert_eq!(entry_notes(harness, &again.key), claimed);
    }
    harness
        .os
        .set_available(os::Memory::Known { bytes: 100 * GIB });
    *ends_the_first_builds(harness, &harness.clock)
        .lock()
        .unwrap() = usize::MAX;
    let answer = run(
        harness,
        &again.session,
        &Asked::of("uses out"),
        &mut Unanswered::new(),
    );
    assert!(passed(&answer), "{answer:?}");
    assert_eq!(starts_of(harness, MAKE).len(), started + 1);
}

#[test]
fn a_session_that_claimed_a_key_again_after_its_build_passed_never_judges_the_old_job_for_it() {
    let harness = Harness::new();
    let again = claimed_again_with_no_room(&harness);
    keeps_its_claim_until_there_is_room_and_then_builds(&harness, &again);
}

#[test]
fn a_session_build_started_after_the_clock_was_set_back_is_followed_by_the_next_call_and_not_built_twice()
 {
    let harness = Harness::new();
    let again = claimed_again_after(&harness, SignedDuration::from_hours(-1));
    harness
        .os
        .set_available(os::Memory::Known { bytes: 100 * GIB });
    let at_once = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    let answer = run(&harness, &again.session, &at_once, &mut Unanswered::new());
    assert!(matches!(answer, CheckRun::Building { .. }), "{answer:?}");
    let started = starts_of(&harness, MAKE);
    harness.os.set(&started.last().unwrap().name, exited(0));
    let answer = run(
        &harness,
        &again.session,
        &Asked::of("uses out"),
        &mut Unanswered::new(),
    );
    assert!(passed(&answer), "{answer:?}");
    assert_eq!(starts_of(&harness, MAKE).len(), started.len());
}

#[test]
fn a_session_that_claimed_a_key_again_after_its_build_failed_never_judges_the_old_job_for_it() {
    let harness = Harness::new();
    builds_the_greeting(&harness);
    harness
        .os
        .set_available(os::Memory::Known { bytes: 100 * GIB });
    let session = open_session(&harness, vec![needs_a_gib()]);
    std::fs::write(session.workspace.join("greeting.txt"), "hello, world").unwrap();
    std::fs::write(session.workspace.join("notes.txt"), "notes").unwrap();
    let at_once = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    let answer = run(&harness, &session, &at_once, &mut Unanswered::new());
    assert!(matches!(answer, CheckRun::Building { .. }), "{answer:?}");
    let key = entries_in_claim_order(&harness)[0].0.clone();
    harness
        .os
        .set(&starts_of(&harness, MAKE)[0].name, exited(1));
    harness.clock.advance(SignedDuration::from_secs(1));
    harness.os.set_available(os::Memory::Known { bytes: 0 });
    let answer = run(&harness, &session, &at_once, &mut Unanswered::new());
    assert!(
        matches!(answer, CheckRun::WaitingForRoom { .. }),
        "{answer:?}"
    );
    keeps_its_claim_until_there_is_room_and_then_builds(&harness, &ClaimedAgain { session, key });
}

#[test]
fn a_lane_waiting_on_a_key_a_session_claimed_again_waits_for_its_new_job_and_never_judges_its_old_one()
 {
    let harness = Harness::new();
    let again = claimed_again_with_no_room(&harness);
    support::quiet_crashes();
    let db = harness.db.clone();
    let lane_clock = lane::VirtualClock::new(harness.clock.now());
    lane_clock.on_sleep(move |_| {
        let building: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM effect WHERE kind = 'build'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if building > 0 {
            std::panic::panic_any(support::CRASH);
        }
    });
    let waited = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        lane_checked_with(&harness, &needs_a_gib(), &lane_clock)
    }));
    assert!(waited.is_err(), "the lane did not wait: {waited:?}");
    assert_eq!(
        builder_of_key(&harness, &again.key),
        Some(again.session.effect),
        "the lane took the session's fresh claim on its key away"
    );
    let notes: Vec<String> = harness
        .sql()
        .prepare("SELECT event FROM transition WHERE machine = 'entry' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(notes.last().map(String::as_str), Some("claim"), "{notes:?}");
}

fn tree_held_by_another(tree: &Path) -> bool {
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(tree.parent().unwrap().join(lane::TREE_LOCK))
        .unwrap();
    match lock.try_lock() {
        Ok(()) => false,
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(std::fs::TryLockError::Error(error)) => panic!("{error}"),
    }
}

#[test]
fn a_waiter_that_is_no_longer_the_builder_once_it_holds_the_key_reads_nothing_of_the_builders_tree()
{
    use std::os::unix::fs::PermissionsExt;
    let harness = Harness::new();
    builds(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    passes_if_it_finds_the_build(&harness);
    let session = session_with_the_greeting(&harness);
    let asked = Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of("uses out")
    };
    let answer = run(&harness, &session, &asked, &mut Unanswered::new());
    assert!(matches!(answer, CheckRun::Building { .. }), "{answer:?}");
    let made = starts_of(&harness, MAKE)[0].clone();
    let unreadable = made.dir.join("out/lib.a");
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
    builds(&harness, vec![exited(0)]);
    let key = entries_in_claim_order(&harness)[0].0.clone();
    let locks = harness
        .state_dir
        .join(lane::BUILDS_DIR)
        .join(lane::LOCKS_DIR);
    std::fs::create_dir_all(&locks).unwrap();
    let key_lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(locks.join(&key))
        .unwrap();
    key_lock.lock().unwrap();
    let db = harness.db.clone();
    let tree = made.dir.clone();
    let taker = std::thread::spawn(move || {
        test_services::until("the session holds the tree", || tree_held_by_another(&tree));
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute(
                "UPDATE cache_entry SET state = 'absent', builder = NULL WHERE key = ?1",
                [&key],
            )
            .unwrap();
        drop(key_lock);
    });
    let os = harness.os.clone();
    let lane_clock = Arc::new(lane::VirtualClock::new(harness.clock.now()));
    let job = made.name.clone();
    lane_clock.on_sleep(move |_| os.set(&job, exited(0)));
    let verdict = lane_checked_with(&harness, &uses_out(), &*lane_clock);
    taker.join().unwrap();
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(verdict, lane::Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(starts_of(&harness, MAKE).len(), 2);
}

#[test]
fn a_session_waiting_on_a_lane_build_whose_lane_was_killed_expires_the_lapsed_claim_and_builds_the_key_itself()
 {
    let harness = Harness::new();
    builds(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    passes_if_it_finds_the_build(&harness);
    support::quiet_crashes();
    let os = harness.os.clone();
    let lane_clock = Arc::new(lane::VirtualClock::new(harness.clock.now()));
    lane_clock.on_sleep(move |_| {
        if os
            .starts()
            .iter()
            .any(|spec| spec.command.first().map(String::as_str) == Some(MAKE))
        {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        lane_checked_with(&harness, &uses_out(), &*lane_clock)
    }));
    assert!(crashed.is_err(), "the lane was not killed: {crashed:?}");
    let lane_job = starts_of(&harness, MAKE)[0].name.clone();
    harness.os.set(&lane_job, exited(0));
    builds(&harness, vec![exited(0)]);
    let session = session_with_the_greeting(&harness);
    harness
        .clock
        .advance(support::TTL + SignedDuration::from_mins(1));
    harness
        .sql()
        .execute(
            "UPDATE unit SET lease_until = ?1 WHERE id = ?2",
            rusqlite::params![
                (harness.clock.now() + support::TTL).as_millisecond(),
                session.claim.unit.id.0
            ],
        )
        .unwrap();
    let answer = run(
        &harness,
        &session,
        &Asked::of("uses out"),
        &mut Unanswered::new(),
    );
    assert!(passed(&answer), "{answer:?}");
    assert_eq!(starts_of(&harness, MAKE).len(), 2);
    let lane_unit: String = harness
        .sql()
        .query_row(
            "SELECT state FROM unit WHERE id != ?1",
            [session.claim.unit.id.0],
            |row| row.get(0),
        )
        .unwrap();
    assert_ne!(lane_unit, "claimed");
}

#[test]
fn a_build_or_a_kept_folder_held_by_a_job_of_the_other_runner_is_refused_with_that_runners_name() {
    let running = || {
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }]
    };
    let names_the_runner = |refused: &str, job: jobs::JobId| {
        for part in [
            &format!("job {job}"),
            "started under the job runner systemd",
            "Set job_runner = \"systemd\"",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    };
    let at_once = |check| Asked {
        wait: SignedDuration::ZERO,
        ..Asked::of(check)
    };

    let harness = Harness::new();
    builds(&harness, running());
    let session = session_with_the_greeting(&harness);
    let first = run(
        &harness,
        &session,
        &at_once("uses out"),
        &mut Unanswered::new(),
    );
    let CheckRun::Building { job, .. } = first else {
        panic!("{first:?}");
    };
    let refused = refused_under_the_supervisor(&harness, &session, &at_once("uses out"));
    names_the_runner(&refused, job);

    let harness = Harness::new();
    harness.check_ends("slow", running());
    let session = open_session(
        &harness,
        vec![
            keyed("slow", "slow", &["*.txt"]),
            keyed("text", READS_TXT, &["*.txt"]),
        ],
    );
    let first = run(&harness, &session, &at_once("slow"), &mut Unanswered::new());
    let CheckRun::Running { job, .. } = first else {
        panic!("{first:?}");
    };
    let refused = refused_under_the_supervisor(&harness, &session, &at_once("text"));
    names_the_runner(&refused, job);
}

const MAKE_OTHER: &str = "make-other";
const USE_OTHER: &str = "use-other";

fn uses_other() -> RunCheck {
    let build = lane::Build {
        name: String::from("other"),
        command: vec![String::from(MAKE_OTHER)],
        keyed: Keyed::reads(["notes.txt"]).unwrap(),
        ..out_build()
    };
    RunCheck {
        keyed: Some(Keyed::reads(["notes.txt"]).unwrap().uses([build]).unwrap()),
        ..run_check("uses other", USE_OTHER)
    }
}

fn session_with_two_builds(harness: &Harness) -> Arc<Session> {
    passes_if_it_finds_the_build(harness);
    harness.check_does(MAKE_OTHER, |spec: &JobSpec| {
        std::fs::create_dir_all(spec.dir.join("out")).unwrap();
        std::fs::write(spec.dir.join("out/lib.a"), "the other").unwrap();
        vec![exited(0)]
    });
    harness.check_ends(USE_OTHER, vec![exited(0)]);
    let session = open_session(harness, vec![needs_a_gib(), uses_other()]);
    std::fs::write(session.workspace.join("greeting.txt"), "hello, world").unwrap();
    std::fs::write(session.workspace.join("notes.txt"), "notes").unwrap();
    Arc::new(session)
}

fn during_its_first_sleep(
    harness: &Arc<Harness>,
    call: impl FnOnce(&Harness) -> CheckRun + Send + 'static,
) -> Arc<Mutex<Option<CheckRun>>> {
    let answered = Arc::new(Mutex::new(None));
    let (hooked, heard) = (Arc::downgrade(harness), Arc::clone(&answered));
    let call = Mutex::new(Some(call));
    harness.clock.on_sleep(move |_| {
        let due = call.lock().unwrap().take();
        if let (Some(harness), Some(call)) = (hooked.upgrade(), due) {
            let answer = call(&harness);
            *heard.lock().unwrap() = Some(answer);
        }
    });
    answered
}

fn notes_of_entries(harness: &Harness) -> Vec<(String, String)> {
    entries_in_claim_order(harness)
        .iter()
        .flat_map(|(key, ..)| entry_notes(harness, key))
        .collect()
}

#[test]
fn a_build_that_waits_for_room_keeps_its_claim_and_its_tree_when_another_call_wants_another_build()
{
    let harness = Arc::new(Harness::new());
    builds(&harness, vec![exited(0)]);
    harness.os.set_available(os::Memory::Known { bytes: 0 });
    let session = session_with_two_builds(&harness);
    let mut unanswered = Unanswered::new();
    let (other, mut followed) = (Arc::clone(&session), unanswered.clone());
    let second = during_its_first_sleep(&harness, move |harness| {
        let at_once = Asked {
            wait: SignedDuration::ZERO,
            ..Asked::of("uses other")
        };
        let answer = run(harness, &other, &at_once, &mut followed);
        harness
            .os
            .set_available(os::Memory::Known { bytes: 100 * GIB });
        answer
    });
    let first = run(&harness, &session, &Asked::of("uses out"), &mut unanswered);
    assert!(passed(&first), "{first:?}");
    let second = second.lock().unwrap().take().unwrap();
    assert_eq!(second.verdict(), "waiting_for_build_place", "{second:?}");
    assert!(
        second
            .in_words()
            .contains("has yet to start the build out."),
        "{}",
        second.in_words()
    );
    assert_eq!(starts_of(&harness, MAKE).len(), 1);
    let events: Vec<String> = notes_of_entries(&harness)
        .into_iter()
        .map(|(event, _)| event)
        .collect();
    assert_eq!(
        events,
        ["claim", "publish", "claim"],
        "the first build is claimed once, and the other is claimed and not started"
    );
    assert_eq!(starts_of(&harness, MAKE_OTHER).len(), 0);
    let later = run(
        &harness,
        &session,
        &Asked::of("uses other"),
        &mut unanswered,
    );
    assert!(passed(&later), "{later:?}");
    let states: Vec<_> = entries_in_claim_order(&harness)
        .into_iter()
        .map(|(_, state, content)| (state, content))
        .collect();
    let published = |content: &str| (String::from("published"), Some(String::from(content)));
    assert_eq!(states, [published("built"), published("the other")]);
}

#[test]
fn a_build_that_ends_while_its_call_sleeps_is_published_by_the_call_that_takes_its_place() {
    let harness = Arc::new(Harness::new());
    builds(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    harness
        .os
        .set_available(os::Memory::Known { bytes: 100 * GIB });
    let session = session_with_two_builds(&harness);
    let mut unanswered = Unanswered::new();
    let (other, mut followed) = (Arc::clone(&session), unanswered.clone());
    let second = during_its_first_sleep(&harness, move |harness| {
        let made = starts_of(harness, MAKE)[0].name.clone();
        harness.os.set(&made, exited(0));
        run(harness, &other, &Asked::of("uses other"), &mut followed)
    });
    let first = run(&harness, &session, &Asked::of("uses out"), &mut unanswered);
    let second = second.lock().unwrap().take().unwrap();
    assert!(passed(&second), "{second:?}");
    assert!(passed(&first), "{first:?}");
    assert_eq!(starts_of(&harness, MAKE).len(), 1);
    let kept: Vec<_> = entries_in_claim_order(&harness)
        .into_iter()
        .map(|(_, _, content)| content.unwrap_or_default())
        .collect();
    assert_eq!(kept, ["built", "the other"]);
}
