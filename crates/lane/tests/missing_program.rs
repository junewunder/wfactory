#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use lane::{
    ClaudeCode, Clock, Cx, Mode, Outcome, Plan, Programs, ReviewAsk, Reviewed, Said, SessionEnv,
    Stop, Transcript, Worker, WorkerChoice,
};
use machines::unit::State;
use os::{FoundProgram, StartError};
use support::{
    Harness, SessionPlan, ask, claimed_at, effects, exited, fix_and_check, starts_of, usage_path,
};
use tracker::{Cause, NewsKind, Tracker, Unit, UnitId};

struct WithoutAPlan(ClaudeCode);

impl Worker for WithoutAPlan {
    fn command(&self, prompt: &str, env: &SessionEnv) -> Result<Vec<String>, String> {
        self.0.command(prompt, env)
    }

    fn read(&self, output: &Path) -> Transcript {
        self.0.read(output)
    }
}

struct Installed {
    harness: Harness,
    bin: PathBuf,
}

impl Installed {
    fn new() -> Installed {
        let harness = Harness::new();
        let bin = harness.dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        harness.os.refuse_start(|spec| {
            let program = &spec.command[0];
            let path = spec.env.get("PATH").map(String::as_str);
            let found = os::find_program(Path::new(program), path);
            (found != FoundProgram::Runnable).then(|| StartError::Refused {
                runner: os::SERVICE_MANAGER,
                name: spec.name.clone(),
                message: format!(
                    "systemd-run failed with exit code 1: {} {program}: No such file or directory",
                    os::NO_EXECUTABLE_FOUND
                ),
            })
        });
        let installed = Installed { harness, bin };
        installed.install("claude");
        installed.install("cargo");
        installed
    }

    fn install(&self, program: &str) {
        os::write_program(self.bin.join(program), "#!/bin/sh\n").unwrap();
    }

    fn remove(&self, program: &str) {
        std::fs::remove_file(self.bin.join(program)).unwrap();
    }

    fn add(&self, title: &str) -> UnitId {
        Tracker::new(&mut self.harness.store())
            .add(title, "Say hello.", "unit", self.harness.clock.now())
            .unwrap()
    }

    fn with_setup<T>(
        &self,
        worker: &dyn Worker,
        holder: &str,
        act: impl FnOnce(&mut lane::Setup<'_>) -> T,
    ) -> T {
        let mut store = self.harness.store();
        let mut setup = self.harness.setup(&mut store, worker);
        setup.settings.holder = String::from(holder);
        setup.settings.usage_file = Some(usage_path(&self.harness));
        setup.settings.max_sessions = Some(2);
        setup
            .passed_env
            .insert(String::from("PATH"), self.bin.display().to_string());
        act(&mut setup)
    }

    fn work(
        &self,
        worker: &dyn Worker,
        holder: &str,
        program: lane::Program,
    ) -> Vec<lane::Settled> {
        self.with_setup(worker, holder, |setup| {
            let programs = Programs::new().with("unit", program);
            lane::work(setup, &programs, Mode::Once).unwrap()
        })
    }

    fn state(&self, unit: UnitId) -> State {
        let (found, _) = Tracker::new(&mut self.harness.store()).show(unit).unwrap();
        found.state
    }

    fn counted(&self, unit: UnitId) -> u32 {
        let attempts = u32::try_from(claimed_at(&self.harness, unit).len()).unwrap();
        tracker::counted_attempts(self.harness.store().sql().unwrap(), unit, attempts).unwrap()
    }

    fn news(&self, after: tracker::Cursor) -> tracker::News {
        tracker::news(
            &self.harness.sql(),
            after,
            self.harness.clock.now() + SignedDuration::from_secs(10),
            lane::USAGE_LIMIT_ENDED,
        )
        .unwrap()
    }
}

fn one_session(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    Ok(match cx.session(&workspace, &ask(&unit.body))? {
        Said::Done { report, .. } => Outcome::Finished { note: report },
        Said::Lost { how } => Outcome::HandedBack { why: how },
        other => unreachable!("{other:?}"),
    })
}

fn session_then_review(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
        unreachable!("the session is planned to be done");
    };
    let review = ReviewAsk {
        prompt: String::from("Review the greeting."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    };
    Ok(match cx.review(&workspace, &candidate, &review)? {
        Reviewed::Pass { report } => Outcome::Finished { note: report },
        Reviewed::Fix { findings: why }
        | Reviewed::AnotherApproach { why }
        | Reviewed::NoVerdict { why } => Outcome::Cant { why },
    })
}

const LANES: [&str; 3] = ["lane-1", "lane-2", "lane-3"];

#[test]
fn units_queued_while_the_workers_program_is_gone_for_an_hour_are_all_worked_once_it_is_back() {
    for has_a_plan in [true, false] {
        let installed = Installed::new();
        let harness = &installed.harness;
        let without = WithoutAPlan(harness.worker.clone());
        let worker: &dyn Worker = if has_a_plan {
            &harness.worker
        } else {
            &without
        };
        let units = ["one", "two", "three"].map(|title| installed.add(title));
        installed.remove("claude");
        let hour = harness.clock.now() + SignedDuration::from_hours(1);
        let mut early = None;
        while harness.clock.now() < hour {
            for lane in LANES {
                installed.work(worker, lane, one_session);
            }
            early.get_or_insert_with(|| installed.news(tracker::Cursor::START));
        }
        let launches = starts_of(harness, "claude").len();
        assert!(
            (3..=10).contains(&launches),
            "the wait grows: {launches} launches"
        );
        for unit in units {
            assert_eq!(installed.state(unit), State::Queued);
            assert_eq!(installed.counted(unit), 0);
        }
        let open = tracker::open_lane_waits(&harness.sql()).unwrap();
        assert!(!open.is_empty());
        for wait in &open {
            assert_eq!(wait.why, open[0].why);
            assert!(wait.why.contains("executed: claude, missing since"));
            assert_eq!(
                Plan::named_in(&wait.why).map(|(plan, _)| plan),
                has_a_plan.then_some(Plan::Claude)
            );
        }
        let told = installed.news(tracker::Cursor::START).items;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].kind, NewsKind::UsagePause);
        assert!(told[0].says.contains("claude"), "{told:?}");
        let early = early.unwrap();
        assert_eq!(early.items.len(), 1, "{early:?}");
        let later = installed.news(early.cursor).items;
        assert!(later.is_empty(), "told once, not at each try: {later:?}");
        assert_eq!(
            lane::read_usage(&usage_path(harness)),
            lane::Usage::default(),
            "other factories on this machine may still find the program"
        );

        installed.install("claude");
        for _ in units {
            harness.plan(SessionPlan::done("hello, world"));
        }
        let give_up = harness.clock.now() + SignedDuration::from_hours(1);
        while units
            .iter()
            .any(|unit| installed.state(*unit) != State::Done)
        {
            assert!(harness.clock.now() < give_up);
            for lane in LANES {
                installed.work(worker, lane, one_session);
            }
        }

        let next = installed.add("four");
        installed.remove("claude");
        let removed = harness.clock.now();
        installed.work(worker, "lane-1", one_session);
        let pause = installed
            .with_setup(worker, "lane-1", |setup| {
                lane::usage_pause(setup, harness.clock.now()).unwrap()
            })
            .unwrap();
        assert!(
            pause.until <= removed + SignedDuration::from_mins(2),
            "a session that started ended the row, so the wait is short again: {pause}"
        );
        assert_eq!(installed.counted(next), 0);
    }
}

#[test]
fn a_reviewer_whose_program_is_gone_costs_no_attempt() {
    let installed = Installed::new();
    let harness = &installed.harness;
    let unit = installed.add("greet");
    let gone = installed.bin.join("claude");
    harness.sessions_know_their_unit(move |_, _| {
        std::fs::remove_file(&gone).unwrap();
        SessionPlan::done("hello, world")
    });
    let settled = installed.work(&harness.worker, "lane-1", session_then_review);
    assert!(
        matches!(&settled[0].ended, Err(Stop::CalledOff { why }) if why.starts_with(tracker::PROGRAM_MISSING_ENDED)),
        "{settled:?}"
    );
    assert_eq!(effects(harness).last().unwrap().2, "review");
    assert_eq!(
        (installed.state(unit), installed.counted(unit)),
        (State::Queued, 0)
    );
    let (_, moves) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(moves.last().unwrap().cause, Cause::ProviderUnreachable);
}

#[test]
fn news_tells_a_missing_reviewer_once_while_the_default_worker_is_healthy() {
    fn reviewed_by_the_other(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
        let workspace = cx.workspace()?;
        let Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
            unreachable!("the session is planned to be done");
        };
        let review = ReviewAsk {
            prompt: String::from("Review the greeting."),
            read_first: Vec::new(),
            time_limit: SignedDuration::from_mins(10),
            worker: Some(WorkerChoice::named("other")),
            asks_what_else: false,
            another_approach: None,
        };
        cx.review(&workspace, &candidate, &review)?;
        unreachable!("the reviewer's program is missing");
    }
    let installed = Installed::new();
    let harness = &installed.harness;
    let unit = installed.add("greet");
    let attempt = || {
        harness.plan(SessionPlan::done("hello, world"));
        installed.with_setup(&harness.worker, "lane-1", |setup| {
            setup.settings.max_sessions = None;
            setup.named_workers.insert(
                String::from("other"),
                std::sync::Arc::new(lane::Script {
                    command: vec![String::from("other-agent")],
                }),
            );
            let programs = Programs::new().with("unit", reviewed_by_the_other);
            lane::work(setup, &programs, Mode::Once).unwrap();
        });
        assert_eq!(installed.state(unit), State::Queued);
    };
    let names_it = |news: &tracker::News| {
        news.items
            .iter()
            .filter(|item| item.says.contains("other-agent, missing since"))
            .count()
    };
    attempt();
    assert!(
        tracker::open_lane_waits(&harness.sql()).unwrap().is_empty(),
        "no lane pauses, so only the unit handed back can tell it"
    );
    let first = installed.news(tracker::Cursor::START);
    assert_eq!((first.items.len(), names_it(&first)), (1, 1), "{first:?}");
    assert_eq!(first.items[0].kind, NewsKind::HandedBack);
    for minutes in [40, 0] {
        harness.clock.advance(SignedDuration::from_mins(minutes));
        attempt();
        let later = installed.news(first.cursor);
        assert!(later.items.is_empty(), "told once: {later:?}");
        let whole = installed.news(tracker::Cursor::START);
        assert_eq!((whole.items.len(), names_it(&whole)), (1, 1), "{whole:?}");
    }
    assert_eq!(installed.counted(unit), 0);
}

#[test]
fn a_worker_that_started_and_exited_with_127_costs_its_attempt() {
    let installed = Installed::new();
    let harness = &installed.harness;
    let unit = installed.add("greet");
    harness.plan(SessionPlan::ends(vec![exited(127)]));
    installed.work(&harness.worker, "lane-1", one_session);
    assert_eq!(installed.counted(unit), 1);
    assert!(!harness.state_dir.join(lane::MISSING_PROGRAMS_FILE).exists());
}

#[test]
fn a_check_whose_program_is_gone_costs_its_attempt_and_pauses_no_lane() {
    let installed = Installed::new();
    let harness = &installed.harness;
    let unit = installed.add("greet");
    installed.remove("cargo");
    for _ in 0..3 {
        harness.plan(SessionPlan::done("hello, world"));
    }
    let settled = installed.work(&harness.worker, "lane-1", fix_and_check);
    assert!(
        !matches!(settled[0].ended, Err(Stop::CalledOff { .. })),
        "{settled:?}"
    );
    assert_eq!(installed.counted(unit), 1);
    assert!(!harness.state_dir.join(lane::MISSING_PROGRAMS_FILE).exists());
}

#[test]
fn a_named_workers_missing_program_holds_no_claim_that_another_worker_could_work() {
    fn asks_the_other(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
        let workspace = cx.workspace()?;
        let other = WorkerChoice::named("other");
        let paused = cx.plan_pause(&workspace, &other)?.is_some();
        let mut request = ask(&unit.body);
        request.worker = (!paused).then_some(other);
        Ok(match cx.session(&workspace, &request)? {
            Said::Done { report, .. } => Outcome::Finished { note: report },
            other => unreachable!("{other:?}"),
        })
    }
    let installed = Installed::new();
    let harness = &installed.harness;
    let unit = installed.add("greet");
    harness.plan(SessionPlan::done("hello, world"));
    for ends_in in [State::Queued, State::Done] {
        installed.with_setup(&harness.worker, "lane-1", |setup| {
            setup.named_workers.insert(
                String::from("other"),
                std::sync::Arc::new(lane::Script {
                    command: vec![String::from("other-agent")],
                }),
            );
            let programs = Programs::new().with("unit", asks_the_other);
            lane::work(setup, &programs, Mode::Once).unwrap();
        });
        assert_eq!(installed.state(unit), ends_in);
    }
    assert_eq!(installed.counted(unit), 1, "only the session that ran");
}
