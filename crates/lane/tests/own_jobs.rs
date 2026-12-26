#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;

use jiff::SignedDuration;
use jobs::{JobId, Jobs, Request};
use lane::{
    Ask, CheckRunner, JobStop, OwnerCheckRun, Restart, RunAsk, SessionScope, Unanswered,
    own_jobs_in_words,
};
use os::Observed;
use support::owner_session::{GATE, OwnerSession, RUNNING};
use support::{Harness, exited, run_check};
use tracker::Claim;

const FIRST: &str = "claude-session-1";
const SECOND: &str = "claude-session-2";

fn run_of(name: &str) -> lane::Run {
    lane::Run {
        name: name.to_owned(),
        command: vec![name.to_owned()],
        time_limit: SignedDuration::from_mins(30),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn that_runs(commands: &[&str]) -> Harness {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    for command in commands {
        harness.check_ends(command, vec![RUNNING]);
    }
    harness
}

fn step_of(harness: &Harness, claim: &Claim) -> SessionScope {
    let ask = Ask {
        may_start: vec![run_of("build"), run_of("lint")],
        ..support::ask("Build it.")
    };
    let sql = harness.sql();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         SELECT ?1, ?2, COALESCE(MAX(seq) + 1, 0), 'session', ?3, 0 FROM effect WHERE unit = ?1 AND attempt = ?2",
        rusqlite::params![claim.unit.id.0, claim.attempt, serde_json::to_string(&ask).unwrap()],
    )
    .unwrap();
    lane::session_scope(
        &harness.store(),
        &harness.state_dir,
        claim.unit.id,
        claim.attempt,
        sql.last_insert_rowid(),
    )
    .unwrap()
}

fn with_runner<T>(harness: &Harness, work: impl FnOnce(&mut CheckRunner<'_>) -> T) -> T {
    let mut store = harness.store();
    let env = BTreeMap::new();
    work(&mut support::runner(&mut store, harness, &env))
}

fn starts(harness: &Harness, scope: &SessionScope, name: &str, more: &[&str]) -> JobId {
    let more: Vec<String> = more.iter().map(|word| (*word).to_owned()).collect();
    let within = SignedDuration::ZERO;
    let started = with_runner(harness, |runner| {
        scope.start_job_with(runner, name, &more, within, &mut Unanswered::new())
    });
    started.unwrap().job().unwrap()
}

fn checks(harness: &Harness, scope: &SessionScope, unanswered: &mut Unanswered) -> String {
    let ask = RunAsk {
        check: String::from("tests"),
        wait: SignedDuration::ZERO,
        restart: Restart::Never,
    };
    let ran = with_runner(harness, |runner| scope.run_check(runner, &ask, unanswered));
    ran.unwrap().in_words()
}

fn lists(harness: &Harness, scope: &SessionScope) -> String {
    let jobs = with_runner(harness, |runner| scope.listed_jobs(runner).unwrap());
    own_jobs_in_words(jobs, &[])
}

fn stops(
    harness: &Harness,
    scope: &SessionScope,
    id: JobId,
    unanswered: &mut Unanswered,
) -> Result<JobStop, lane::Error> {
    let wait = SignedDuration::from_mins(1);
    with_runner(harness, |runner| {
        scope.stop_job(runner, id, wait, unanswered)
    })
}

fn owner_stops(session: &mut OwnerSession<'_>, id: JobId) -> Result<JobStop, lane::Error> {
    let wait = SignedDuration::from_mins(1);
    session.with_runner(|scope, runner, checks, unanswered| {
        scope.stop_job(runner, id, wait, (checks, unanswered))
    })
}

fn owner_lists(session: &mut OwnerSession<'_>) -> String {
    let jobs = session.with_runner(|scope, runner, _, _| scope.listed_jobs(runner).unwrap());
    own_jobs_in_words(jobs, &[])
}

fn asked_in_the_shell(harness: &Harness, tag: Option<&str>) -> Request {
    let request = Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("serve")],
        dir: harness.root.clone(),
        env: BTreeMap::new(),
        output_dir: harness.state_dir.join(lane::JOBS_DIR),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: std::time::Duration::from_secs(1),
        time_limit: None,
        tag: tag.map(String::from),
    };
    std::fs::create_dir_all(&request.output_dir).unwrap();
    request
}

fn typed_in_the_shell(harness: &Harness, tag: Option<&str>) -> JobId {
    let request = asked_in_the_shell(harness, tag);
    let now = lane::Clock::now(&*harness.clock);
    Jobs::new(&mut harness.store(), &*harness.os)
        .launch(&request, "owner", now)
        .unwrap()
        .id
}

fn held_in_the_shell(harness: &Harness) -> JobId {
    let machine_file = harness.state_dir.join("machine.toml");
    std::fs::write(&machine_file, "[slots]\nphone = 1\n").unwrap();
    let request = Request {
        slots: vec![String::from("phone")],
        ..asked_in_the_shell(harness, None)
    };
    let held_for = os::HeldFor {
        pid: 7,
        program: String::from("agent"),
        why: String::from("a test"),
    };
    let now = lane::Clock::now(&*harness.clock);
    Jobs::new(&mut harness.store(), &*harness.os)
        .with_policy(jobs::Policy {
            machine_file: Some(machine_file),
            ..jobs::Policy::default()
        })
        .taking_slots(jobs::TakesSlots::Holding(held_for))
        .launch(&request, "owner", now)
        .unwrap()
        .id
}

fn dev_server(harness: &Harness) -> JobId {
    let started = lane::DevServers {
        named: &[lane::DevServer::new("web", ["serve"], 1 << 30)],
        checkout: &harness.root,
        store: &mut harness.store(),
        os: &*harness.os,
        clock: &*harness.clock,
        state_dir: &harness.state_dir,
        env: &BTreeMap::new(),
        stop_timeout: std::time::Duration::from_secs(1),
        actor: "session",
    }
    .start("web", lane::HeldPort::Refuse);
    started.unwrap().now.last_run.unwrap().job
}

fn is_stopped(harness: &Harness, id: JobId) -> bool {
    let job = jobs::load_job(&harness.sql(), id).unwrap();
    job.state == machines::job::State::Stopped
}

#[test]
fn a_units_session_lists_its_jobs_and_checks_with_the_live_ones_first() {
    let harness = that_runs(&["build one", "build two", "lint", "cargo test"]);
    let claim = harness.claim("build the thing");
    let scope = step_of(&harness, &claim);
    assert_eq!(lists(&harness, &scope), "This session has started no job.");
    let one = starts(&harness, &scope, "build", &["one"]);
    let two = starts(&harness, &scope, "build", &["two"]);
    let lint = starts(&harness, &scope, "lint", &[]);
    checks(&harness, &scope, &mut Unanswered::new());
    harness.clock.advance(SignedDuration::from_secs(5));
    let name = jobs::load_job(&harness.sql(), one).unwrap().name;
    harness.os.set(&name, exited(3));
    let check = JobId(lint.0 + 1);
    assert_eq!(
        lists(&harness, &scope),
        format!(
            "The jobs this session started, those that run or wait first:
- job {two}, build two: running for 5s
- job {lint}, lint: running for 5s
- job {check}, tests (a check): running for 5s
- job {one}, build one: ended after 5s: failed (exit 3)"
        )
    );
    let of_the_check = with_runner(&harness, |runner| {
        scope.job(runner, check, SignedDuration::ZERO, &mut Unanswered::new())
    });
    let said = of_the_check.unwrap().in_words();
    assert!(
        said.starts_with(&format!("the job tests (job {check}) is still running"))
            && said.contains("Call `job` again, or the tool that started it,")
            && !said.contains("waits"),
        "submit takes no check to wait on: {said}"
    );
    let of_a_job = with_runner(&harness, |runner| {
        scope.job(runner, two, SignedDuration::ZERO, &mut Unanswered::new())
    });
    let said = of_a_job.unwrap().in_words();
    assert!(
        said.contains(&format!("submit waits with job {two}")),
        "{said}"
    );
}

#[test]
fn a_list_shows_the_last_five_that_ended_and_counts_the_rest() {
    let commands: Vec<String> = (0..7).map(|nth| format!("build {nth}")).collect();
    let harness = that_runs(&commands.iter().map(String::as_str).collect::<Vec<_>>());
    let claim = harness.claim("build the thing");
    let scope = step_of(&harness, &claim);
    for nth in 0..7 {
        let id = starts(&harness, &scope, "build", &[&nth.to_string()]);
        harness.clock.advance(SignedDuration::from_secs(1));
        stops(&harness, &scope, id, &mut Unanswered::new()).unwrap();
    }
    let listed = lists(&harness, &scope);
    let order: Vec<Option<usize>> = (0..7)
        .map(|nth| listed.find(&format!("build {nth}:")))
        .collect();
    assert_eq!(order[..2], [None, None], "{listed}");
    assert!(
        order[2..].windows(2).all(|pair| pair[0] > pair[1]),
        "{listed}"
    );
    assert!(
        listed.ends_with("\n2 that ended before these are left out."),
        "{listed}"
    );
}

#[test]
fn a_stopped_job_says_that_its_session_stopped_it_and_a_second_stop_is_no_error() {
    let harness = that_runs(&["build", "cargo test"]);
    let claim = harness.claim("build the thing");
    let scope = step_of(&harness, &claim);
    let build = starts(&harness, &scope, "build", &[]);
    let unanswered = &mut Unanswered::new();
    let why = format!("the session that started it, {}, stopped it", scope.session);

    let stopped = stops(&harness, &scope, build, unanswered).unwrap();
    assert!(matches!(stopped, JobStop::Asked(_)), "{stopped:?}");
    let ending = format!("the job build (job {build}) was stopped: {why}, after ");
    assert!(
        stopped.in_words().starts_with(&ending),
        "{}",
        stopped.in_words()
    );
    assert!(is_stopped(&harness, build));

    let again = stops(&harness, &scope, build, unanswered).unwrap();
    assert!(matches!(again, JobStop::HadEnded(_)), "{again:?}");
    assert!(again.in_words().contains(&ending), "{}", again.in_words());
    let listed = lists(&harness, &scope);
    assert!(listed.contains(&format!("was stopped: {why}")), "{listed}");

    checks(&harness, &scope, unanswered);
    let check = JobId(build.0 + 1);
    stops(&harness, &scope, check, unanswered).unwrap();
    assert!(is_stopped(&harness, check));
    let anew = checks(&harness, &scope, unanswered);
    assert!(
        anew.contains("is still running") && anew.contains(&format!("job {} ", check.0 + 1)),
        "the check runs again on the next call: {anew}"
    );
}

#[test]
fn a_job_that_outlasts_the_wait_after_its_stop_is_said_to_be_stopping() {
    let harness = that_runs(&["build"]);
    harness.os.on_stop(|_| None);
    let claim = harness.claim("build the thing");
    let scope = step_of(&harness, &claim);
    let build = starts(&harness, &scope, "build", &[]);
    let stopped = stops(&harness, &scope, build, &mut Unanswered::new()).unwrap();
    assert_eq!(
        stopped.in_words(),
        format!(
            "the job build (job {build}) was told to stop and has not ended yet. Call `job` with id {build} to wait for its end."
        )
    );
    let listed = lists(&harness, &scope);
    assert!(
        listed.contains("told to stop and not ended yet, after 1m"),
        "{listed}"
    );
}

#[test]
fn no_session_lists_or_stops_a_job_that_is_not_its_own_and_the_refusal_says_whose_it_is() {
    let harness = that_runs(&["build", "serve", "lint", GATE]);
    let claim = harness.claim("build the thing");
    let (scope, other) = (step_of(&harness, &claim), step_of(&harness, &claim));
    let mut owner = OwnerSession::new(&harness, &harness.root, FIRST, run_check(GATE, GATE));
    let of_an_owner = owner.looks().job().unwrap();
    let of_another_step = starts(&harness, &other, "lint", &[]);
    let unit = claim.unit.id;
    let step = format!("t{unit}.a{}.s7", claim.attempt);
    let hold = held_in_the_shell(&harness);
    let ends_the_hold =
        format!("`job hold` began in a shell: end it there with `job release {hold}`");
    let foreign = [
        (hold, ends_the_hold.as_str()),
        (
            typed_in_the_shell(&harness, None),
            "started with `job start` in a shell",
        ),
        (
            typed_in_the_shell(&harness, Some(&step)),
            "a lane started it for unit",
        ),
        (
            typed_in_the_shell(
                &harness,
                Some(&format!("{}0123456789abcdef.1", lane::JOB_RUN_TAG)),
            ),
            "started with `job run` in a shell",
        ),
        (
            dev_server(&harness),
            "it is the dev server web, which runs on for every session of its checkout: stop it there with the `dev_server` tool",
        ),
        (
            typed_in_the_shell(&harness, Some("something-else")),
            "no tool of a session started it",
        ),
        (
            of_another_step,
            "another session started it, or an earlier prompt of this one",
        ),
        (JobId(99), "there is no job of that id"),
    ];
    let refusals = foreign
        .iter()
        .map(|(id, why)| {
            (
                *id,
                *why,
                stops(&harness, &scope, *id, &mut Unanswered::new()),
            )
        })
        .chain([(
            of_an_owner,
            "another session started it",
            stops(&harness, &scope, of_an_owner, &mut Unanswered::new()),
        )])
        .collect::<Vec<_>>()
        .into_iter()
        .chain(
            foreign
                .iter()
                .map(|(id, why)| (*id, *why, owner_stops(&mut owner, *id))),
        )
        .collect::<Vec<_>>();
    for (id, why, refused) in refusals {
        let refused = refused.unwrap_err().to_string();
        let whose = format!("job {id} is not this session's to stop: ");
        assert!(
            refused.starts_with(&whose) && refused.contains(why),
            "{refused}"
        );
        assert!(id == JobId(99) || !is_stopped(&harness, id), "{refused}");
    }
    assert_eq!(lists(&harness, &scope), "This session has started no job.");
    assert_eq!(owner_lists(&mut owner).matches("- job ").count(), 1);
}

#[test]
fn an_owners_session_lists_jobs_and_checks_and_runs_a_stopped_check_anew() {
    let harness = that_runs(&[GATE, "build one"]);
    let mut session = OwnerSession::of(&harness);
    session.scope.may_start = vec![run_of("build")];
    assert_eq!(
        owner_lists(&mut session),
        "This session has started no job."
    );
    let build = session.with_runner(|scope, runner, _, unanswered| {
        let on = [String::from("one")];
        scope
            .start_job_with(runner, "build", &on, SignedDuration::ZERO, unanswered)
            .unwrap()
            .job()
            .unwrap()
    });
    let check = session.looks().job().unwrap();
    assert_eq!(
        owner_lists(&mut session),
        format!(
            "The jobs this session started, those that run or wait first:
- job {build}, build one: running for 0s
- job {check}, gate (a check): running for 0s"
        )
    );
    let stopped = owner_stops(&mut session, check).unwrap().in_words();
    assert!(
        stopped.contains(&format!(
            "was stopped: the session that started it, {FIRST}, stopped it"
        )),
        "{stopped}"
    );
    let anew = session.looks();
    assert!(matches!(anew, OwnerCheckRun::Running { .. }), "{anew:?}");
    assert_ne!(anew.job(), Some(check));
}

#[test]
fn a_run_two_sessions_wait_for_is_not_stopped_by_either_while_the_other_waits() {
    let harness = that_runs(&[GATE]);
    let session =
        |holder| OwnerSession::new(&harness, &harness.root, holder, run_check(GATE, GATE));
    let (mut first, mut second) = (session(FIRST), session(SECOND));
    let run = first.looks().job().unwrap();
    assert_eq!(second.looks().job(), Some(run));

    assert_eq!(owner_lists(&mut second), "This session has started no job.");
    let refused = owner_stops(&mut second, run).unwrap_err().to_string();
    assert!(refused.contains("another session started it"), "{refused}");

    let left = owner_stops(&mut first, run).unwrap();
    assert!(matches!(left, JobStop::LeftToOthers { .. }), "{left:?}");
    assert!(!is_stopped(&harness, run));
    assert_eq!(second.looks().job(), Some(run));
    assert_eq!(second.looks().verdict(), "running");
}
