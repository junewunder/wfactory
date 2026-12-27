#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use jobs::{JobId, Jobs};
use lane::{
    Ask, Clock, Cx, Error, JOB_ENDED, Mode, Outcome, Programs, SESSION_ENDED, Said, Stop, Submitted,
};
use machines::unit::State;
use os::Observed;
use support::{Harness, SessionPlan, arg_after, exited, prompt_of, starts_of};
use tracker::{Claim, NewUnit, Tracker, UnitId};

fn run_of(name: &str, limit_mins: i64) -> lane::Run {
    lane::Run {
        name: name.to_owned(),
        command: vec![name.to_owned()],
        time_limit: SignedDuration::from_mins(limit_mins),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn jobs_ask() -> Ask {
    Ask {
        may_start: vec![run_of("build", 30), run_of("lint", 30)],
        ..support::ask("Build it, then read the build's log.")
    }
}

fn builder(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut ask = jobs_ask();
    if unit.kind == "named-builder" {
        ask.worker = Some(lane::WorkerChoice::named("editor"));
    }
    match cx.session_until_settled(&workspace, &ask, 2)? {
        Said::Done { report, .. } => Ok(Outcome::finished(report)),
        other => Ok(support::outcome_of(other).unwrap()),
    }
}

fn slow_builder(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ask = Ask {
        may_start: vec![run_of("build", 1)],
        ..support::ask("Build it.")
    };
    let said = cx.session(&workspace, &ask)?;
    Ok(support::outcome_of(said).unwrap())
}

fn does_not_wait(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &jobs_ask())?;
    Ok(support::outcome_of(said).unwrap())
}

fn finisher(_: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::finished("nothing to do"))
}

fn programs() -> Programs {
    Programs::new()
        .with("builder", builder)
        .with("named-builder", builder)
        .with("does-not-wait", does_not_wait)
        .with("slow-builder", slow_builder)
        .with("finisher", finisher)
}

fn add(harness: &Harness, title: &str, kind: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title,
                kind,
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn work_once(harness: &Harness) {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    lane::work(&mut setup, &programs(), Mode::Once).unwrap();
}

fn state(harness: &Harness, id: UnitId) -> State {
    Tracker::new(&mut harness.store()).show(id).unwrap().0.state
}

fn job_named(harness: &Harness, command: &str) -> jobs::Job {
    let mut store = harness.store();
    Jobs::new(&mut store, &*harness.os)
        .list(None)
        .unwrap()
        .into_iter()
        .find(|job| job.spec.command == [command])
        .unwrap()
}

fn stop_notes(harness: &Harness, job: JobId) -> Vec<String> {
    harness
        .sql()
        .prepare(
            "SELECT note FROM transition WHERE machine = 'job' AND subject = ?1 AND event = 'stop'",
        )
        .unwrap()
        .query_map([job.0], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn events(harness: &Harness) -> Vec<(i64, String)> {
    harness
        .sql()
        .prepare("SELECT subject, event FROM transition WHERE machine = 'unit' ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn starts_and_waits() -> SessionPlan {
    SessionPlan {
        writes: vec![(String::from("plan.txt"), String::from("half done"))],
        starts: vec![String::from("build"), String::from("lint")],
        waits: Some(String::from("I will read the build's log when it ends")),
        then: vec![exited(0)],
        ..SessionPlan::default()
    }
}

#[test]
fn a_session_starts_a_job_and_submits_waits_and_its_unit_waits_while_the_lane_works_another() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 11,
            memory_in_use: None,
        }],
    );
    harness.check_ends(
        "lint",
        vec![Observed::Running {
            pid: 12,
            memory_in_use: None,
        }],
    );
    let built = add(&harness, "build the thing", "builder");
    let other = add(&harness, "sweep the yard", "finisher");
    harness.plan(starts_and_waits());
    harness.plan(SessionPlan::says(Submitted::Done, "the build passed"));

    work_once(&harness);
    assert_eq!(state(&harness, built), State::Waiting);
    let build = job_named(&harness, "build");
    let lint = job_named(&harness, "lint");
    let effect = &starts_of(&harness, "claude")[0].env["WF_EFFECT"];
    assert_eq!(build.tag, Some(format!("t1.a1.e{effect}.j0.r1")));
    assert_eq!(lint.tag, Some(format!("t1.a1.e{effect}.j1.r1")));
    assert!(
        stop_notes(&harness, build.id).is_empty(),
        "the job the session waits on outlived its session"
    );
    assert_eq!(
        stop_notes(&harness, lint.id),
        [SESSION_ENDED],
        "every other job of the session was stopped with it"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:plan.txt", harness.branch(1))]
        ),
        "half done",
        "the work tree was kept for the next session"
    );

    work_once(&harness);
    assert_eq!(state(&harness, other), State::Done);
    assert_eq!(state(&harness, built), State::Waiting);
    assert_eq!(
        events(&harness),
        [
            (built.0, String::from("claim")),
            (built.0, String::from("suspend")),
            (other.0, String::from("claim")),
            (other.0, String::from("finish")),
        ],
        "the lane let go of the waiting unit and took the next"
    );

    std::fs::write(&build.spec.output, "compiling\nbuild ok\n").unwrap();
    harness.os.set(&build.name, exited(0));
    work_once(&harness);
    assert_eq!(state(&harness, built), State::Done);
    assert_eq!(
        events(&harness)[4..],
        [
            (built.0, String::from("resume")),
            (built.0, String::from("finish")),
        ]
    );
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 2);
    let first = prompt_of(&sessions[0]);
    let second = prompt_of(&sessions[1]);
    assert!(!first.contains(JOB_ENDED), "{first}");
    assert!(
        second.starts_with("Build it, then read the build's log.\n\n---\n"),
        "{second}"
    );
    assert!(second.contains(JOB_ENDED), "{second}");
    assert!(
        second.contains(&format!(
            "- the job build (job {}) succeeded (exit 0), after ",
            build.id
        )),
        "{second}"
    );
    assert!(
        second.contains(&format!(
            "Its whole output is in {}.",
            build.spec.output.display()
        )),
        "{second}"
    );
    assert_eq!(
        arg_after(&sessions[1], "--resume"),
        arg_after(&sessions[0], "--session-id"),
        "the second session continues the first"
    );
    assert_eq!(sessions[0].dir, sessions[1].dir, "one work tree for both");
}

#[test]
fn a_waited_on_job_past_its_limit_is_stopped_by_tidy_and_the_next_session_hears_it_timed_out() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 11,
            memory_in_use: None,
        }],
    );
    harness.check_ends(
        "lint",
        vec![Observed::Running {
            pid: 12,
            memory_in_use: None,
        }],
    );
    let built = add(&harness, "build the thing", "builder");
    harness.plan(starts_and_waits());
    harness.plan(SessionPlan::says(Submitted::HandsBack, "too slow"));
    work_once(&harness);
    assert_eq!(state(&harness, built), State::Waiting);
    let build = job_named(&harness, "build");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    assert!(lane::tidy(&mut setup).unwrap().stopped.is_empty());
    harness.clock.advance(SignedDuration::from_mins(31));
    assert_eq!(lane::tidy(&mut setup).unwrap().stopped, [build.id]);
    drop(setup);
    drop(store);
    work_once(&harness);
    let second = prompt_of(&starts_of(&harness, "claude")[1]);
    assert!(
        second.contains(&format!(
            "- the job build (job {}) ran past its limit of 30m, after ",
            build.id
        )),
        "{second}"
    );
}

fn open_session(harness: &Harness, claim: &Claim, ask: &Ask) -> i64 {
    let sql = harness.sql();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         SELECT ?1, ?2, COALESCE(MAX(seq) + 1, 0), 'session', ?3, 0 FROM effect WHERE unit = ?1 AND attempt = ?2",
        rusqlite::params![claim.unit.id.0, claim.attempt, serde_json::to_string(ask).unwrap()],
    )
    .unwrap();
    sql.last_insert_rowid()
}

fn start(harness: &Harness, claim: &Claim, effect: i64, names: &[&str]) -> Vec<JobId> {
    let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    support::started_jobs(
        &mut harness.store(),
        &harness.os,
        &harness.clock,
        &harness.state_dir,
        (claim.unit.id, claim.attempt, effect),
        &names,
    )
}

#[test]
fn waits_naming_a_job_the_session_did_not_start_is_refused_with_the_ids_it_did_start() {
    let harness = Harness::new();
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 11,
            memory_in_use: None,
        }],
    );
    harness.check_ends(
        "lint",
        vec![Observed::Running {
            pid: 12,
            memory_in_use: None,
        }],
    );
    let claim = harness.claim("build the thing");
    let effect = open_session(&harness, &claim, &jobs_ask());
    let other = open_session(&harness, &claim, &jobs_ask());
    let waits = |job: JobId| {
        lane::submit_waits(
            &mut harness.store(),
            claim.unit.id,
            claim.attempt,
            effect,
            job,
            "later",
            harness.clock.now(),
        )
    };
    let refused = waits(JobId(99)).unwrap_err();
    assert!(matches!(refused, Error::NotStartedBySession { .. }));
    assert_eq!(
        refused.to_string(),
        "job 99 was not started by this session: the jobs it started are none"
    );
    let ours = start(&harness, &claim, effect, &["build", "lint"]);
    let theirs = start(&harness, &claim, other, &["build"]);
    assert_eq!(
        waits(theirs[0]).unwrap_err().to_string(),
        format!(
            "job {} was not started by this session: the jobs it started are {}, {}",
            theirs[0], ours[0], ours[1]
        )
    );
    assert_eq!(
        lane::submit(
            &mut harness.store(),
            claim.unit.id,
            claim.attempt,
            effect,
            Submitted::Waits,
            "later",
            harness.clock.now(),
        )
        .unwrap_err()
        .to_string(),
        Error::WaitsWithoutAJob.to_string()
    );
    let submitted: i64 = harness
        .sql()
        .query_row("SELECT count(*) FROM submission", [], |row| row.get(0))
        .unwrap();
    assert_eq!(submitted, 0, "nothing refused was recorded");
    waits(ours[1]).unwrap();
    let kept: Option<i64> = harness
        .sql()
        .query_row(
            "SELECT job FROM submission WHERE effect = ?1 AND outcome = 'waits'",
            [effect],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(kept, Some(ours[1].0));
}

#[test]
fn tidy_keeps_the_job_an_ended_session_waits_on_and_stops_its_others() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 11,
            memory_in_use: None,
        }],
    );
    harness.check_ends(
        "lint",
        vec![Observed::Running {
            pid: 12,
            memory_in_use: None,
        }],
    );
    let claim = harness.claim("build the thing");
    let effect = open_session(&harness, &claim, &jobs_ask());
    let started = start(&harness, &claim, effect, &["build", "lint"]);
    lane::submit_waits(
        &mut harness.store(),
        claim.unit.id,
        claim.attempt,
        effect,
        started[0],
        "later",
        harness.clock.now(),
    )
    .unwrap();
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    assert!(
        lane::tidy(&mut setup).unwrap().stopped.is_empty(),
        "an open session's jobs are its own"
    );
    harness
        .sql()
        .execute(
            "UPDATE effect SET result = '{}', ended_at = 0 WHERE id = ?1",
            [effect],
        )
        .unwrap();
    assert_eq!(lane::tidy(&mut setup).unwrap().stopped, [started[1]]);
    assert_eq!(stop_notes(&harness, started[1]), [SESSION_ENDED]);
    assert!(stop_notes(&harness, started[0]).is_empty());
}

#[test]
fn a_job_of_that_name_still_running_is_not_started_again() {
    let harness = Harness::new();
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 11,
            memory_in_use: None,
        }],
    );
    let claim = harness.claim("build the thing");
    let effect = open_session(&harness, &claim, &jobs_ask());
    let first = start(&harness, &claim, effect, &["build"]);
    let again = start(&harness, &claim, effect, &["build"]);
    assert_eq!(first, again);
    assert_eq!(starts_of(&harness, "build").len(), 1);
}

#[test]
fn start_job_names_the_other_runner_instead_of_reporting_the_sessions_job_still_running() {
    let harness = Harness::new();
    harness.check_ends("build", vec![support::owner_session::RUNNING]);
    let claim = harness.claim("build the thing");
    let effect = open_session(&harness, &claim, &jobs_ask());
    let job = start(&harness, &claim, effect, &["build"])[0];
    let mut store = harness.store();
    let scope = lane::session_scope(
        &store,
        &harness.state_dir,
        claim.unit.id,
        claim.attempt,
        effect,
    )
    .unwrap();
    let supervisor = test_services::Scripted::called(os::JOB_SUPERVISOR);
    let env = std::collections::BTreeMap::new();
    let mut runner = support::runner(&mut store, &harness, &env);
    assert_eq!(scope.running(&mut runner).unwrap(), [job]);
    runner.os = &supervisor;
    let refused = scope
        .start_job(
            &mut runner,
            "build",
            SignedDuration::ZERO,
            &mut lane::Unanswered::new(),
        )
        .unwrap_err();
    support::left_running_under_systemd(&harness, job, &refused.to_string());
    assert!(supervisor.starts().is_empty());
}

#[test]
fn one_offered_job_runs_on_two_targets_at_once_and_on_the_same_target_once() {
    let harness = Harness::new();
    for command in ["build one", "build two"] {
        harness.check_ends(
            command,
            vec![Observed::Running {
                pid: 11,
                memory_in_use: None,
            }],
        );
    }
    let claim = harness.claim("build the thing");
    let effect = open_session(&harness, &claim, &jobs_ask());
    let mut store = harness.store();
    let scope = lane::session_scope(
        &store,
        &harness.state_dir,
        claim.unit.id,
        claim.attempt,
        effect,
    )
    .unwrap();
    let env = std::collections::BTreeMap::new();
    let mut runner = support::runner(&mut store, &harness, &env);
    let mut start = |target: &str| {
        scope
            .start_job_with(
                &mut runner,
                "build",
                &[target.to_owned()],
                SignedDuration::ZERO,
                &mut lane::Unanswered::new(),
            )
            .unwrap()
    };
    let ((one, two), log) = support::captured(|| {
        let started = ["one", "two"].map(|target| start(target).job().unwrap());
        (started[0], started[1])
    });
    let logged = log.named("job.started_by_session");
    assert_eq!(logged.len(), 2, "{logged:?}");
    for started in logged {
        assert_eq!(started["run"], "build", "the log leaves the target out");
        assert_eq!(started["span.job_name"], "build");
    }
    assert_ne!(one, two);
    let again = start("one");
    assert!(
        matches!(&again, lane::JobStart::Started { name, job, began: lane::Began::Before { .. }, .. } if name == "build one" && *job == one),
        "{again:?}"
    );
    let now = scope
        .job(
            &mut runner,
            two,
            SignedDuration::ZERO,
            &mut lane::Unanswered::new(),
        )
        .unwrap();
    assert!(
        now.in_words()
            .starts_with(&format!("the job build two (job {two}) is still running")),
        "{}",
        now.in_words()
    );
    let commands: Vec<Vec<String>> = starts_of(&harness, "build")
        .into_iter()
        .map(|spec| spec.command)
        .collect();
    assert_eq!(commands, [["build", "one"], ["build", "two"]]);
}

#[test]
fn a_job_a_session_waits_on_is_stopped_when_its_program_ends_without_waiting() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 11,
            memory_in_use: None,
        }],
    );
    harness.check_ends(
        "lint",
        vec![Observed::Running {
            pid: 12,
            memory_in_use: None,
        }],
    );
    let unit = add(&harness, "build the thing", "does-not-wait");
    harness.plan(starts_and_waits());
    work_once(&harness);
    assert_eq!(state(&harness, unit), State::Queued);
    let build = job_named(&harness, "build");
    assert_eq!(stop_notes(&harness, build.id), [lane::PROGRAM_ENDED]);
}

#[test]
fn codex_passes_the_runs_personal_variables_to_its_tool_server_by_name() {
    let harness = Harness::new();
    add(&harness, "build the thing", "builder");
    harness.plan(SessionPlan::says(Submitted::Done, "built"));
    let worker = lane::Codex::new("test");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &worker);
    setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
    setup.passed_env.extend([
        ("WF_PERSONAL_SHOW_TITLE".into(), "true".into()),
        ("WF_PERSONAL_PAPER".into(), "lined".into()),
        ("WF_OTHER".into(), "unrelated".into()),
    ]);
    lane::work(&mut setup, &programs(), Mode::Once).unwrap();
    let session = &starts_of(&harness, "codex")[0];
    assert_eq!(session.env["WF_PERSONAL_SHOW_TITLE"], "true");
    let entry = session
        .command
        .iter()
        .find(|arg| arg.starts_with("mcp_servers="))
        .unwrap();
    let config: toml::Table = toml::from_str(entry).unwrap();
    let names = config["mcp_servers"]["wf"]["env_vars"].as_array().unwrap();
    for name in ["WF_PERSONAL_SHOW_TITLE", "WF_PERSONAL_PAPER"] {
        assert!(
            names.contains(&toml::Value::from(name)),
            "pass {name} in {entry}"
        );
    }
    assert!(!names.contains(&toml::Value::from("WF_OTHER")), "{entry}");
    assert!(!entry.contains("lined"), "{entry}");
}

#[test]
fn a_session_after_an_answer_starts_cold_and_still_hears_how_the_earlier_job_ended() {
    for kind in ["builder", "named-builder"] {
        waits_then_asks(kind);
    }
}

fn waits_then_asks(kind: &str) {
    let harness = Harness::new();
    let named = kind == "named-builder";
    let native = "00000000-0000-7000-8000-000000000003";
    let history = harness.dir.path().join("sessions");
    let run = || {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_mins(1);
        if named {
            let mut worker = lane::Codex::new("test");
            worker.sessions = Some(history.clone());
            setup
                .named_workers
                .insert("editor".into(), std::sync::Arc::new(worker));
            setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
        }
        lane::work(&mut setup, &programs(), Mode::Once).unwrap();
    };
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 11,
            memory_in_use: None,
        }],
    );
    harness.check_ends(
        "lint",
        vec![Observed::Running {
            pid: 12,
            memory_in_use: None,
        }],
    );
    let built = add(&harness, "build the thing", kind);
    let mut plan = starts_and_waits();
    if named {
        plan.output =
            Some(serde_json::json!({"type":"thread.started","thread_id":native}).to_string());
    }
    harness.plan(plan);
    harness.plan(SessionPlan {
        asks: vec![lane::OwnerQuestion {
            question: String::from("Ship the warnings?"),
            ..lane::OwnerQuestion::default()
        }],
        submits: vec![(Submitted::Needs, String::from("Ship the warnings?"))],
        then: vec![exited(0)],
        ..SessionPlan::default()
    });
    harness.plan(SessionPlan::says(Submitted::Done, "shipped"));
    run();
    if named {
        let dir = history.join("2026/01/01");
        std::fs::create_dir_all(&dir).unwrap();
        let cwd = &starts_of(&harness, "codex")[0].dir;
        std::fs::write(
            dir.join(format!("rollout-{native}.jsonl")),
            serde_json::json!({"type":"session_meta","payload":{"id":native,"cwd":cwd}})
                .to_string(),
        )
        .unwrap();
    }
    let build = job_named(&harness, "build");
    harness.os.set(&build.name, exited(0));
    run();
    assert_eq!(state(&harness, built), State::Waiting);
    Tracker::new(&mut harness.store())
        .answer(
            &tracker::QuestionRef::Id(tracker::QuestionId(1)),
            None,
            "yes",
            harness.clock.now(),
        )
        .unwrap();
    run();
    assert_eq!(state(&harness, built), State::Done);
    let sessions = starts_of(&harness, if named { "codex" } else { "claude" });
    assert_eq!(sessions.len(), 3);
    let (resume, id) = if named {
        ("resume", native)
    } else {
        ("--resume", arg_after(&sessions[0], "--session-id").unwrap())
    };
    if named {
        let kept_under_the_apps_own_id: i64 = harness
            .store()
            .sql()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM effect WHERE kind = ?1 AND json_extract(result, ?2) = ?3",
                [lane::SESSION_STEP, lane::APPS_OWN_ID_IN_A_RESULT, native],
                |row| row.get(0),
            )
            .unwrap();
        assert!(kept_under_the_apps_own_id > 0);
    }
    assert_eq!(arg_after(&sessions[1], resume), Some(id));
    assert_eq!(
        arg_after(&sessions[2], resume),
        None,
        "a session after an answer starts cold"
    );
    let third = prompt_of(&sessions[2]);
    assert!(third.contains(lane::ANSWERS_HEARD), "{third}");
    assert!(
        third.contains(&format!(
            "- the job build (job {}) succeeded (exit 0), after ",
            build.id
        )),
        "{third}"
    );
}

#[test]
fn a_job_past_its_limit_while_its_session_still_runs_is_stopped_by_the_lane() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 11,
            memory_in_use: None,
        }],
    );
    let unit = add(&harness, "build the thing", "slow-builder");
    harness.plan(SessionPlan {
        starts: vec![String::from("build")],
        then: vec![Observed::Running {
            pid: 4,
            memory_in_use: None,
        }],
        ..SessionPlan::default()
    });
    work_once(&harness);
    assert_eq!(state(&harness, unit), State::Queued);
    let build = job_named(&harness, "build");
    assert_eq!(
        stop_notes(&harness, build.id),
        [lane::past_its_limit(SignedDuration::from_mins(1))]
    );
}

struct AnotherProvider(lane::ClaudeCode);

impl lane::Worker for AnotherProvider {
    fn provider(&self) -> &str {
        "another"
    }

    fn accepts_legacy_step(&self, _command: Option<&[String]>, _finished: bool) -> bool {
        false
    }

    fn can_continue(&self, _id: &str, _workspace: &std::path::Path) -> Result<(), String> {
        Ok(())
    }

    fn command(&self, prompt: &str, env: &lane::SessionEnv) -> Result<Vec<String>, String> {
        self.0.command(prompt, env)
    }

    fn read(&self, output: &std::path::Path) -> lane::Transcript {
        self.0.read(output)
    }
}

fn a_lane_goes_on_with_a_wait_of_the_owners(
    harness: &Harness,
    worker: &dyn lane::Worker,
    kind: &str,
) {
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 11,
            memory_in_use: None,
        }],
    );
    let built = add(harness, "build the thing", kind);
    let claim = harness.take(built);
    let taken = harness.owners_session();
    harness.session_answers(&taken, vec![support::Answer::WaitsOn("build")]);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, worker);
    setup.taken_by = Some(taken);
    let settled = lane::work_one(&mut setup, &programs(), &claim);
    assert!(
        matches!(settled.ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    drop(setup);
    let unit = harness.unit(&claim);
    assert_eq!((unit.state, unit.holder), (State::Waiting, None));
    let build = job_named(harness, "build");
    assert!(stop_notes(harness, build.id).is_empty());

    let tree = lane::work_tree(&harness.state_dir, built, 1);
    let transcripts = harness
        .dir
        .path()
        .join(support::CLAUDE_PROJECTS)
        .join(lane::project_dir_name(&tree));
    std::fs::create_dir_all(&transcripts).unwrap();
    std::fs::write(transcripts.join("claude-test.jsonl"), "{}\n").unwrap();

    harness.os.set(&build.name, exited(0));
    harness.plan(SessionPlan::says(Submitted::Done, "the build passed"));
    let mut setup = harness.setup(&mut store, worker);
    setup.named_workers.insert(
        String::from("editor"),
        std::sync::Arc::new(AnotherProvider(harness.worker.clone())),
    );
    let settled = lane::work(&mut setup, &programs(), Mode::Once).unwrap();
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Finished { .. })),
        "{settled:?}"
    );
    assert_eq!(harness.unit(&claim).attempt, 1);
    let sessions = starts_of(harness, "claude");
    assert_eq!(sessions.len(), 1);
    assert_eq!(arg_after(&sessions[0], "--resume"), None);
    assert!(arg_after(&sessions[0], "--session-id").is_some());
    assert_eq!(sessions[0].dir, tree);
    let prompt = prompt_of(&sessions[0]);
    assert!(
        prompt.contains(JOB_ENDED)
            && prompt.contains(&format!(
                "- the job build (job {}) succeeded (exit 0), after ",
                build.id
            )),
        "{prompt}"
    );
}

#[test]
fn a_lane_taking_a_unit_an_owners_session_let_wait_starts_a_fresh_session_that_hears_the_job() {
    let harness = Harness::new();
    a_lane_goes_on_with_a_wait_of_the_owners(&harness, &harness.worker, "builder");
}

#[test]
fn a_lane_of_another_provider_goes_on_with_an_owners_wait_at_the_same_attempt() {
    for kind in ["builder", "named-builder"] {
        let harness = Harness::new();
        let worker = AnotherProvider(harness.worker.clone());
        a_lane_goes_on_with_a_wait_of_the_owners(&harness, &worker, kind);
    }
}

#[test]
fn a_launch_the_service_manager_never_answered_is_not_called_started_and_a_second_call_starts_it() {
    let harness = Harness::new();
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 11,
            memory_in_use: None,
        }],
    );
    let claim = harness.claim("build the thing");
    let effect = open_session(&harness, &claim, &jobs_ask());
    let mut store = harness.store();
    let scope = lane::session_scope(
        &store,
        &harness.state_dir,
        claim.unit.id,
        claim.attempt,
        effect,
    )
    .unwrap();
    let env = std::collections::BTreeMap::new();
    let mut runner = support::runner(&mut store, &harness, &env);
    let mut start = || {
        support::captured(|| {
            scope
                .start_job(
                    &mut runner,
                    "build",
                    SignedDuration::ZERO,
                    &mut lane::Unanswered::new(),
                )
                .unwrap()
        })
    };

    harness.os.unreachable("no answer in 5s");
    let (unanswered, log) = start();
    assert_eq!(unanswered.job(), None);
    for words in [
        unanswered.in_words(),
        unanswered.in_owner_words("wait"),
        unanswered.in_taken_unit_words("wait"),
    ] {
        assert_eq!(
            words,
            "the job build did not start: launch_failed: the service manager could not be asked: no answer in 5s. There is no job to follow or wait on. Make the same start_job call to try again."
        );
    }
    assert!(log.named("job.started_by_session").is_empty());
    let lost = job_named(&harness, "build");
    assert_eq!(lost.state, machines::job::State::Lost);

    harness.os.reachable();
    let (started, log) = start();
    let lane::JobStart::Started {
        job,
        began: lane::Began::Now { .. },
        ..
    } = started
    else {
        panic!("{started:?}");
    };
    assert_ne!(job, lost.id);
    assert_eq!(log.named("job.started_by_session").len(), 1);
}

#[test]
fn a_job_that_waits_for_room_is_not_started_once_its_unit_is_submitted() {
    let harness = Harness::new();
    let claim = harness.claim("build the thing");
    let mut ask = jobs_ask();
    for run in &mut ask.may_start {
        run.memory_needed = Some(1 << 30);
    }
    let effect = open_session(&harness, &claim, &ask);
    let mut store = harness.store();
    let scope = lane::session_scope(
        &store,
        &harness.state_dir,
        claim.unit.id,
        claim.attempt,
        effect,
    )
    .unwrap();
    let env = std::collections::BTreeMap::new();
    let mut runner = support::runner(&mut store, &harness, &env);
    let memory = |bytes| harness.os.set_available(os::Memory::Known { bytes });
    memory(0);
    let submits_as_room_appears = |_: &jobs::NoRoom| {
        lane::submit(
            &mut harness.store(),
            claim.unit.id,
            claim.attempt,
            effect,
            lane::Submitted::Done,
            "done",
            lane::Clock::now(&*harness.clock),
        )
        .unwrap();
        memory(64 << 30);
    };
    let refused = scope
        .start_job_later(
            &mut runner,
            "build",
            &[],
            &lane::StartsLater {
                asked_at: lane::Clock::now(&*harness.clock),
                numbered_after: &|last_run| last_run + 1,
                hears_no_room: &submits_as_room_appears,
                withdrawn: &|| None,
            },
            &mut lane::Unanswered::new(),
        )
        .unwrap_err();
    assert!(
        matches!(refused, lane::Error::SubmittedMeanwhile),
        "{refused:?}"
    );
    assert!(harness.os.starts().is_empty());
}
