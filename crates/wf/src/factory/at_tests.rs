use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use lane::Clock;
use machines::planned_command::State;
use os::{End, How, Lingering, Observed, Os, Unreachable};
use test_services::{Call, Scripted};
use tracker::{Acting, PlannedCommand, PlannedCommands};

use super::Factory;
use super::at::{Ground, Ran, arguments, cancel, list, run_planned};
use crate::cli::{AtArgs, FactoryCli, FactoryCommand};
use crate::output::Render;
use crate::up::{PLANNED_OUTPUT_DIR, PlannedLine};

const MODEL: &str = "F_MODEL";
const AN_HOUR: SignedDuration = SignedDuration::from_hours(1);
const A_SECOND: SignedDuration = SignedDuration::from_secs(1);

struct Stepped(Cell<Timestamp>);

impl Clock for Stepped {
    fn now(&self) -> Timestamp {
        self.0.get()
    }

    fn awake(&self) -> SignedDuration {
        self.0.get().duration_since(Timestamp::UNIX_EPOCH)
    }

    fn sleep(&self, duration: SignedDuration) {
        self.0.set(self.0.get() + duration);
    }
}

struct Night {
    dir: tempfile::TempDir,
    os: Scripted,
    clock: Stepped,
    ran: RefCell<Vec<Vec<String>>>,
}

impl Night {
    fn new() -> Night {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let os = Scripted::new();
        os.set_lingering(Lingering::On);
        Night {
            dir,
            os,
            clock: Stepped(Cell::new(Timestamp::from_second(1_800_000_000).unwrap())),
            ran: RefCell::default(),
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn with_ground<T>(&self, act: impl FnOnce(&Ground<'_>) -> T) -> T {
        act(&Ground {
            os: &self.os,
            clock: &self.clock,
            state_dir: &self.state_dir(),
        })
    }

    fn step(&self, by: SignedDuration) {
        self.clock.sleep(by);
    }

    fn plan_as(&self, factory: &Factory, words: &[&str]) -> anyhow::Result<PlannedLine> {
        let cli = FactoryCli::try_parse_from(["f", "at"].iter().chain(words))?;
        let acting = cli.acting()?;
        let FactoryCommand::At(AtArgs {
            plan: Some(plan), ..
        }) = &cli.command
        else {
            panic!("{words:?} plans nothing");
        };
        let from = (Path::new("/bin/f"), self.dir.path());
        self.with_ground(|ground| factory.plan_command(ground, plan, &acting, from))
    }

    fn plan(&self, words: &[&str]) -> anyhow::Result<PlannedLine> {
        let shell = Factory::new("f")
            .env("PATH", "/no-worker-here")
            .env(MODEL, "chosen-in-the-shell");
        self.plan_as(&shell, words)
    }

    fn due(&self) -> Vec<os::TimedCommand> {
        let mut due = self.os.timers();
        due.retain(|timed| timed.at <= self.clock.now());
        due
    }

    fn fire(&self) {
        for timed in self.due() {
            let id = timed.command.last().unwrap().parse().unwrap();
            self.run_as_the_service(id, &timed);
        }
    }

    fn run_as_the_service(&self, id: i64, timed: &os::TimedCommand) -> Ran {
        let factory = Factory::new("f").with_planned_variables(|name| timed.env.get(name).cloned());
        self.with_ground(|ground| {
            run_planned(ground, id, &mut |command| {
                let words = arguments(ground.state_dir, command);
                self.ran.borrow_mut().push(command.words.clone());
                let cli =
                    FactoryCli::try_parse_from(std::iter::once(String::from("f")).chain(words))
                        .unwrap();
                let FactoryCommand::Up(args) = &cli.command else {
                    panic!("only up is planned here");
                };
                let place = (self.dir.path(), Path::new("/bin/f"));
                let acting = cli.acting().unwrap();
                let state_dir = cli.global.state_dir.as_deref().unwrap();
                Ok(factory
                    .up_on(&self.os, place, args, &acting, state_dir, &self.clock)
                    .map(drop)
                    .map_err(|error| format!("{error:#}")))
            })
            .unwrap()
        })
    }

    fn run_with(&self, id: i64, ends: Result<(), String>) -> Ran {
        self.with_ground(|ground| {
            run_planned(ground, id, &mut |command| {
                self.ran.borrow_mut().push(command.words.clone());
                Ok(ends.clone())
            })
            .unwrap()
        })
    }

    fn command(&self, id: i64) -> PlannedCommand {
        let mut store =
            crate::commands::open_store_as_it_stands(&self.state_dir(), self.clock.now()).unwrap();
        PlannedCommands::new(&mut store).get(id).unwrap()
    }

    fn lanes(&self) -> Option<u32> {
        let mut store = crate::commands::open_store(&self.state_dir(), self.clock.now()).unwrap();
        let run = tracker::Runs::new(&mut store).open_run().unwrap();
        run.map(|run| run.lanes)
    }

    fn times_run(&self) -> usize {
        self.ran.borrow().len()
    }

    fn list(&self) -> String {
        self.with_ground(|ground| list(ground).unwrap().human())
    }
}

#[test]
fn a_planned_up_opens_the_run_at_its_time_and_a_second_one_changes_its_lanes_later_with_the_variables_of_the_planning_shell()
 {
    let night = Night::new();
    night
        .plan(&[
            "2h",
            "--by",
            "overseer-1",
            "--note",
            "quiet hours",
            "--",
            "up",
            "--lanes",
            "2",
        ])
        .unwrap();
    night.plan(&["9h", "--", "up", "--lanes", "1"]).unwrap();

    night.step(AN_HOUR * 2 - A_SECOND);
    night.fire();
    assert_eq!((night.lanes(), night.times_run()), (None, 0));

    night.step(A_SECOND);
    night.fire();
    assert_eq!(night.lanes(), Some(2));
    let first = night.command(1);
    assert_eq!(first.state, State::Done, "{first:?}");
    assert_eq!(first.planned_by, "overseer-1");
    assert_eq!(first.why, "quiet hours");
    assert_eq!(night.command(2).state, State::Planned);

    night.step(AN_HOUR * 7);
    night.fire();
    let second = night.command(2);
    assert_eq!(second.state, State::Done, "{second:?}");
    assert_eq!((night.lanes(), night.times_run()), (Some(1), 2));

    let passed_to_lanes: Vec<_> = night
        .os
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::InstallService(service) => Some(service.env),
            _ => None,
        })
        .collect();
    assert_eq!(passed_to_lanes.len(), 2);
    for env in passed_to_lanes {
        assert_eq!(env.get(MODEL).unwrap(), "chosen-in-the-shell");
        assert_eq!(env.get("PATH").unwrap(), "/no-worker-here");
        assert!(!env.contains_key(super::at::PLANNED_ENV), "{env:?}");
    }
    assert!(night.os.timers().is_empty(), "a timer that ran is removed");
}

#[test]
fn a_command_that_fails_says_why_and_is_not_tried_again() {
    let night = Night::new();
    night.plan(&["1h", "--", "down"]).unwrap();
    night.step(AN_HOUR);
    night.run_with(1, Err(String::from("exit status: 1")));
    let output = night.state_dir().join(PLANNED_OUTPUT_DIR).join("1.out");
    std::fs::write(&output, "error: no run is open\n").unwrap();
    let failed = night.command(1);
    assert_eq!(failed.state, State::Failed);
    assert_eq!(failed.ended_because.as_deref(), Some("exit status: 1"));
    let again = night.run_with(1, Ok(()));
    assert!(matches!(again, Ran::NotToBeRun(command) if command.state == State::Failed));
    assert_eq!(night.times_run(), 1);
    assert!(night.os.timers().is_empty());
    let listed = night.list();
    assert!(listed.contains("exit status: 1"), "{listed}");
    assert!(listed.contains(&output.display().to_string()), "{listed}");
}

#[test]
fn one_cancelled_before_its_time_never_runs_even_when_its_timer_could_not_be_removed() {
    let night = Night::new();
    night.plan(&["1h", "--", "up", "--lanes", "1"]).unwrap();
    night.os.refuse_service_once_installed(|call| {
        matches!(call, Call::RemoveTimer(_)).then(|| Unreachable {
            runner: os::SERVICE_MANAGER,
            why: String::from("jammed"),
        })
    });
    let overseer = Acting::new("overseer-1", "the plan's week is spent").unwrap();
    night
        .with_ground(|ground| cancel(ground, 1, &overseer))
        .unwrap();
    assert_eq!(night.os.timers().len(), 1);
    night.step(AN_HOUR);
    night.os.refuse_service_once_installed(|_| None);
    night.fire();
    assert_eq!((night.lanes(), night.times_run()), (None, 0));
    let cancelled = night.command(1);
    assert_eq!(cancelled.state, State::Cancelled);
    assert_eq!(cancelled.ended_by.as_deref(), Some("overseer-1"));
    assert!(night.os.timers().is_empty(), "the timer left is removed");
    let refused = night
        .with_ground(|ground| cancel(ground, 1, &overseer))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("is cancelled"), "{refused}");
}

#[test]
fn a_second_process_started_for_a_command_that_runs_does_not_run_it_and_leaves_its_timer_alone() {
    let night = Night::new();
    night.plan(&["1h", "--", "down"]).unwrap();
    night.step(AN_HOUR);
    let ran = Cell::new(0);
    night.with_ground(|ground| {
        run_planned(ground, 1, &mut |_| {
            ran.set(ran.get() + 1);
            let second = night.run_with(1, Ok(()));
            assert!(matches!(second, Ran::NotToBeRun(command) if command.state == State::Running));
            assert_eq!(night.os.timers().len(), 1);
            Ok(Ok(()))
        })
        .unwrap();
    });
    assert_eq!((ran.get(), night.times_run()), (1, 0));
    assert_eq!(night.command(1).state, State::Done);
}

#[test]
fn after_a_sleep_it_runs_when_less_than_an_hour_late_and_is_missed_otherwise() {
    let night = Night::new();
    night.plan(&["1h", "--", "down"]).unwrap();
    night.plan(&["2h", "--", "down"]).unwrap();
    night.step(AN_HOUR * 2 - A_SECOND);
    night.run_with(1, Ok(()));
    assert_eq!(night.command(1).state, State::Done);
    night.step(AN_HOUR + A_SECOND);
    night.run_with(2, Ok(()));
    let missed = night.command(2);
    assert_eq!(missed.state, State::Missed);
    let why = missed.ended_because.unwrap();
    assert!(why.contains("1h late"), "{why}");
    assert_eq!(night.times_run(), 1);
    assert!(night.os.timers().is_empty());
}

#[test]
fn one_started_before_its_time_waits_for_it() {
    let night = Night::new();
    let at = night.plan(&["1h", "--", "down"]).unwrap().command.at;
    night.run_with(1, Ok(()));
    assert_eq!(night.command(1).started_at, Some(at));
}

#[test]
fn only_commands_that_change_the_run_or_its_units_are_planned_and_they_say_who_and_where_before_the_dashes()
 {
    let night = Night::new();
    let factory = Factory::new("f").command(clap::Command::new("sweep"), |_, _| Ok(()));
    for (words, says) in [
        (&["status"][..], "not a command at takes"),
        (&["at", "list"], "not a command at takes"),
        (&["at", "1h", "--", "down"], "not a command at takes"),
        (&["up", "--dry-run"], "not a command at takes"),
        (&["down", "--dry-run"], "not a command at takes"),
        (&["sweep"], "not a command at takes"),
        (&["up", "--lane", "2"], "--lanes"),
        (&["up", "--help"], "Usage"),
        (&["--by", "owner", "down"], "--by before the --"),
        (&["down", "--by", "owner"], "--by before the --"),
        (&["down", "--state-dir", "/x"], "--state-dir before the --"),
        (&["--machine", "den", "down"], "--machine before the --"),
        (&["down", "--machine=den"], "--machine before the --"),
    ] {
        let planned: Vec<&str> = ["1h", "--"].iter().chain(words).copied().collect();
        let refused = night.plan_as(&factory, &planned).unwrap_err().to_string();
        assert!(refused.contains(says), "{words:?}: {refused}");
    }
    assert!(night.os.timers().is_empty());
    assert_eq!(night.list(), "no command is planned");
}

#[test]
fn the_reason_for_planning_it_is_the_commands_own_unless_it_has_one() {
    let night = Night::new();
    let words = |command: &[&str]| {
        let planned: Vec<&str> = ["1h", "--by", "overseer-1", "--note", "quiet", "--"]
            .iter()
            .chain(command)
            .copied()
            .collect();
        night.plan(&planned).unwrap().command
    };
    assert_eq!(words(&["down"]).words, ["down", "--note", "quiet"]);
    assert_eq!(
        words(&["down", "--why", "done"]).words,
        ["down", "--why", "done"]
    );
    let negative = words(&["tracker", "prioritize", "1", "--", "-5"]);
    assert_eq!(
        negative.words,
        ["tracker", "prioritize", "1", "--note", "quiet", "--", "-5"]
    );
    assert_eq!(
        arguments(Path::new("/s"), &negative)[..4],
        ["--state-dir", "/s", "--by", "overseer-1"]
    );
}

#[test]
fn a_time_is_kept_to_the_second_it_ends_in_and_one_that_passed_is_refused() {
    let night = Night::new();
    night.step(SignedDuration::from_millis(300));
    let planned = night.plan(&["1m", "--", "down"]).unwrap().command;
    assert_eq!(planned.at.as_millisecond(), 1_800_000_061_000);
    assert_eq!(night.os.timers()[0].at, planned.at);
    let refused = night
        .plan(&["2027-01-01T00:00:00Z", "--", "down"])
        .unwrap_err()
        .to_string();
    assert!(refused.contains("has passed"), "{refused}");
    assert!(FactoryCli::try_parse_from(["f", "at", "none", "--", "down"]).is_err());
}

#[test]
fn a_command_whose_timer_could_not_be_set_is_refused_and_not_left_planned() {
    let night = Night::new();
    night.os.refuse_service_once_installed(|call| {
        matches!(call, Call::SetTimer(_)).then(|| Unreachable {
            runner: os::SERVICE_MANAGER,
            why: String::from("jammed"),
        })
    });
    let refused = night.plan(&["1h", "--", "down"]).unwrap_err();
    assert!(format!("{refused:#}").contains("jammed"), "{refused:#}");
    assert_eq!(night.command(1).state, State::Failed);
    night.os.unreachable("no bus");
    let refused = night.plan(&["1h", "--", "down"]).unwrap_err().to_string();
    assert!(refused.contains("at planned nothing"), "{refused}");
}

#[test]
fn the_list_settles_a_command_whose_process_is_gone_and_leaves_one_it_cannot_see() {
    let night = Night::new();
    for _ in 0..4 {
        night.plan(&["1h", "--", "down"]).unwrap();
    }
    let name = |id| {
        let store = crate::commands::open_store(&night.state_dir(), night.clock.now()).unwrap();
        crate::up::planned_command_name(&store, id).unwrap()
    };
    let ended = Observed::Ended(End {
        how: How::Exited { code: 101 },
        ended_at: None,
        memory_peak: None,
        cpu_ns: None,
        timed_out: false,
    });
    let states = || {
        (1..=4)
            .map(|id| night.command(id).state)
            .collect::<Vec<_>>()
    };
    night.step(AN_HOUR);
    let mut store = crate::commands::open_store(&night.state_dir(), night.clock.now()).unwrap();
    PlannedCommands::new(&mut store)
        .start(1, night.clock.now())
        .unwrap();
    drop(store);
    night.os.set(&name(2), ended);
    night.os.set(
        &name(3),
        Observed::Running {
            pid: 7,
            memory_in_use: None,
        },
    );
    night.os.unreachable("jammed");
    night.list();
    assert_eq!(
        states(),
        [
            State::Running,
            State::Planned,
            State::Planned,
            State::Planned
        ],
        "an unanswered question settles nothing"
    );
    night.os.reachable();
    night.list();
    assert_eq!(
        states(),
        [State::Failed, State::Failed, State::Planned, State::Planned]
    );
    night.step(AN_HOUR);
    night.list();
    assert_eq!(
        states(),
        [State::Failed, State::Failed, State::Planned, State::Missed]
    );
    assert_eq!(night.os.timers().len(), 1);
    assert_eq!(night.os.manager_answers(), Ok(()));
}

#[test]
fn a_newer_factory_runs_the_planned_up_that_moves_an_older_builds_run_and_migrates_its_store() {
    const OLDER: &str = "runs";
    let night = Night::new();
    let path = night.state_dir().join(crate::commands::DATABASE_FILE);
    store::create_as_of(&path, uuid::Uuid::from_u128(7), OLDER).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO run (started_at, upped_at, lanes, grace_ms) VALUES (1, 1, 1, 0)",
    )
    .unwrap();
    let schema = || -> i64 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    };
    let older = schema();
    assert!(older < store::SCHEMA_VERSION);
    night.plan(&["1h", "--", "up", "--lanes", "2"]).unwrap();
    night.list();
    night.step(AN_HOUR);
    night.with_ground(|ground| {
        run_planned(ground, 1, &mut |_| {
            assert_eq!(schema(), older, "only up migrates the store of an open run");
            crate::commands::open_store_to_move_the_run(
                ground.state_dir,
                ground.clock.now(),
                |_| Ok(()),
            )
            .unwrap();
            Ok(Ok(()))
        })
        .unwrap();
    });
    assert_eq!(schema(), store::SCHEMA_VERSION);
    assert_eq!(night.command(1).state, State::Done);
}
