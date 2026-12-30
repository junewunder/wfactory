use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use lane::Clock;
use machines::planned_command::State;
use os::{End, How, Lingering, Observed, Os, Unreachable};
use test_services::{Call, Scripted};
use tracker::{Acting, Cursor, NewsKind, PlannedCommand, PlannedCommands};

use super::Factory;
use super::at::{Ground, Ran, arguments, cancel, dismiss, list, run_planned};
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
        let cli = FactoryCli::read_by_the_command_built_once(["f", "at"].iter().chain(words))?;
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
                let cli = FactoryCli::read_by_the_command_built_once(
                    std::iter::once(String::from("f")).chain(words),
                )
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

    fn status(&self) -> crate::status::Status {
        let mut store = crate::commands::open_store(&self.state_dir(), self.clock.now()).unwrap();
        crate::up::settle_planned(&self.os, &mut store, self.clock.now()).unwrap();
        let landers = crate::status::Landers {
            branch: "main",
            scopes: None,
            landing_limit: lane::LANDING_LIMIT,
            fetched_base: None,
        };
        crate::status::status(&mut store, &self.os, self.clock.now(), None, &landers, None).unwrap()
    }

    fn waits_on_the_owner(&self) -> Vec<i64> {
        let wrong = self.status().needs_the_owner.planned_commands;
        wrong.iter().map(|wrong| wrong.command.id).collect()
    }

    fn news(&self, after: Cursor) -> (Vec<(NewsKind, String)>, Cursor) {
        let store = crate::commands::open_store(&self.state_dir(), self.clock.now()).unwrap();
        let tiers = std::collections::BTreeMap::new();
        let shown = crate::status::read_news(&store, after, self.clock.now(), &tiers).unwrap();
        let items = shown.items.into_iter();
        let said = items.map(|item| (item.item.kind, item.item.says)).collect();
        (said, shown.cursor)
    }

    fn opens_a_run(&self, up: &tracker::Up) {
        let mut store = crate::commands::open_store(&self.state_dir(), self.clock.now()).unwrap();
        tracker::Runs::new(&mut store)
            .up(up, self.clock.now())
            .unwrap();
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

    night.plan(&["1h", "--", "down"]).unwrap();
    night
        .with_ground(|ground| cancel(ground, 2, &Acting::default()))
        .unwrap();
    let listed = night.list();
    assert!(listed.contains("by the operator"), "{listed}");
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
    assert_eq!(night.command(1).state, State::Cancelled);
    assert_eq!(night.waits_on_the_owner(), Vec::<i64>::new());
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
        asleep: None,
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

fn two_lanes() -> tracker::Up {
    tracker::Up {
        lanes: Some(2),
        ..tracker::Up::default()
    }
}

#[test]
fn an_up_the_open_runs_settings_refuse_is_refused_when_it_is_planned_with_the_message_of_up() {
    let night = Night::new();
    let shell = |model: &str| {
        Factory::new("f")
            .env("PATH", "/no-worker-here")
            .env(MODEL, model)
    };
    night
        .plan_as(&shell("a"), &["1h", "--", "up", "--lanes", "2"])
        .unwrap();
    night.step(AN_HOUR);
    night.fire();
    assert_eq!(night.lanes(), Some(2));

    let up = ["1h", "--", "up", "--lanes", "3"];
    let refused = night.plan_as(&shell("b"), &up).unwrap_err();
    let refused = format!("{refused:#}");
    let cli = FactoryCli::try_parse_from(["f", "up", "--lanes", "3"]).unwrap();
    let FactoryCommand::Up(args) = &cli.command else {
        panic!("up parses as up");
    };
    let place = (night.dir.path(), Path::new("/bin/f"));
    let by_up = shell("b")
        .up_on(
            &night.os,
            place,
            args,
            &Acting::default(),
            &night.state_dir(),
            &night.clock,
        )
        .map(drop)
        .unwrap_err()
        .to_string();
    assert!(by_up.contains(MODEL), "{by_up}");
    assert!(refused.contains(&by_up), "{refused}");
    assert!(refused.starts_with("nothing is planned"), "{refused}");
    assert_eq!(night.status().planned_commands, []);
    assert!(night.os.timers().is_empty());

    let named = ["1h", "--", "up", "--lanes", "3", "--change-setting", MODEL];
    night.plan_as(&shell("b"), &named).unwrap();

    night.plan(&["2h", "--", "down"]).unwrap();
    let after_the_down = ["3h", "--", "up", "--lanes", "3"];
    let planned = night.plan_as(&shell("b"), &after_the_down).unwrap().human();
    assert!(
        planned.contains("assumed: run 1 has ended by then"),
        "{planned}"
    );
    assert!(planned.contains("planned command 3 (down)"), "{planned}");
}

#[test]
fn a_grant_not_given_a_missing_program_and_an_unknown_kind_refuse_a_plan_at_once() {
    let night = Night::new();
    night.opens_a_run(&tracker::Up {
        until: tracker::StopTime::At(night.clock.now() + AN_HOUR * 9),
        ..two_lanes()
    });
    let by = ["1h", "--by", "overseer-1", "--note", "more to do", "--"];
    let later_stop = [&by[..], &["up", "--until", "none"]].concat();
    let refused = format!("{:#}", night.plan(&later_stop).unwrap_err());
    assert!(
        refused.contains("`grant 1 later-stop --note WHY`"),
        "{refused}"
    );
    let drop = [&by[..], &["tracker", "drop", "1"]].concat();
    let refused = format!("{:#}", night.plan(&drop).unwrap_err());
    assert!(refused.contains("`grant 1 drop --note WHY`"), "{refused}");

    let needs_a_program = Factory::new("f")
        .env("PATH", "/no-worker-here")
        .requires("fake-worker");
    let too_soon = (night.clock.now() + AN_HOUR / 2).to_string();
    for (words, says) in [
        (
            &["up", "--lanes", "1"][..],
            "the factory requires fake-worker",
        ),
        (&["resize", "1", "2", "0"], "at least one lane"),
        (&["machine", "set", "memory_reserve", "lots"], "lots"),
        (
            &["machine", "set", "slots.heavy", "1", "--until", &too_soon],
            "is not later than",
        ),
        (
            &[
                "goal-lane",
                "start",
                "trim",
                "--label",
                "slow",
                "--goal",
                " ",
                "--note",
                "x",
            ],
            "goal",
        ),
        (
            &[
                "settings", "set", "--effort", "low", "--kind", "nope", "--note", "x",
            ],
            "nope",
        ),
    ] {
        let words = [&["1h", "--"][..], words].concat();
        let refused = night.plan_as(&needs_a_program, &words).unwrap_err();
        let refused = format!("{refused:#}");
        assert!(refused.contains(says), "{words:?}: {refused}");
        assert!(refused.starts_with("nothing is planned"), "{refused}");
    }
    for (words, says) in [
        (&["up", "--lanes", "1", "--effort", "low"][..], "--note"),
        (&["up", "--model", "a b", "--note", "x"], "a b"),
        (
            &["up", "--effort", "low", "--worker", "cdx", "--note", "x"],
            "has no worker",
        ),
        (
            &["settings", "set", "--use-worker", "cdx", "--note", "x"],
            "has no worker",
        ),
        (&["repair-note", "7", " "], "the note is empty"),
    ] {
        let refused = night.plan(&[&["1h", "--"][..], words].concat());
        let refused = format!("{:#}", refused.unwrap_err());
        assert!(refused.contains(says), "{words:?}: {refused}");
        assert!(refused.starts_with("nothing is planned"), "{refused}");
    }
    let refused = night
        .plan(&["1h", "--", "up", "--kind", "nope=1"])
        .unwrap_err();
    let refused = format!("{refused:#}");
    assert!(refused.contains("names no kind of lane"), "{refused}");
    assert!(night.os.timers().is_empty());
    assert_eq!(night.list(), "no command is planned");
}

#[test]
fn a_planned_limit_for_a_while_is_judged_from_the_time_it_is_planned_for() {
    let night = Night::new();
    let later = (night.clock.now() + AN_HOUR * 2).to_string();
    let in_between = (night.clock.now() + AN_HOUR / 2)
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%H:%M")
        .to_string();
    for until in ["10m", &in_between, &later] {
        let set = ["machine", "set", "slots.heavy", "1", "--until", until];
        night.plan(&[&["1h", "--"], &set[..]].concat()).unwrap();
    }
    assert_eq!(night.os.timers().len(), 3);
}

#[test]
fn a_down_planned_after_a_planned_up_is_accepted_with_no_run_open_and_says_what_it_assumed() {
    let night = Night::new();
    let alone = night.plan(&["9h", "--", "down"]).unwrap();
    assert_eq!(alone.assumed, ["a run is open then. None is open now"]);
    let up = night.plan(&["1h", "--", "up", "--lanes", "2"]).unwrap();
    assert_eq!(up.assumed, Vec::<String>::new());
    let down = night.plan(&["8h", "--", "down"]).unwrap();
    assert_eq!(down.command.state, State::Planned);
    let [assumed] = &down.assumed[..] else {
        panic!("{:?}", down.assumed);
    };
    assert!(assumed.contains("None is open now"), "{assumed}");
    assert!(
        assumed.contains("planned command 2 (up --lanes 2)"),
        "{assumed}"
    );
    assert!(down.human().contains(assumed), "{}", down.human());
    assert_eq!(night.os.timers().len(), 3);

    for words in [
        &["resize", "7", "1", "2"][..],
        &["tracker", "park", "99"],
        &["tracker", "edit", "99", "--title", "x"],
        &["go-on"],
    ] {
        let words = [&["2h", "--"][..], words].concat();
        assert_eq!(night.plan(&words).unwrap().assumed.len(), 1, "{words:?}");
    }
}

#[test]
fn a_command_on_a_unit_says_the_state_it_assumed_and_is_refused_once_that_unit_is_done() {
    let night = Night::new();
    let mut store = crate::commands::open_store(&night.state_dir(), night.clock.now()).unwrap();
    let mut tracker = tracker::Tracker::new(&mut store);
    let now = night.clock.now();
    let unit = tracker.add("say hello", "", "unit", now).unwrap();
    let assumed = |words: &[&str]| {
        let words = [&["1h", "--"][..], words].concat();
        night.plan(&words).map(|planned| planned.assumed)
    };
    assert_eq!(
        assumed(&["tracker", "park", "1"]).unwrap(),
        Vec::<String>::new()
    );
    assert!(
        assumed(&["tracker", "edit", "1", "--title", "say hello twice"])
            .unwrap()
            .is_empty()
    );
    let fixed = format!(
        "{:#}",
        assumed(&["tracker", "edit", "1", "--payload", "5"]).unwrap_err()
    );
    assert!(fixed.contains("--like 1"), "{fixed}");
    let requeue = assumed(&["tracker", "requeue", "1"]).unwrap();
    assert!(requeue[0].contains("it is queued now"), "{requeue:?}");
    let done = assumed(&["tracker", "done", "1"]).unwrap().join("\n");
    for says in ["it is queued now", "finds proof then"] {
        assert!(done.contains(says), "{done}");
    }
    let claim = tracker.claim("lane-1", AN_HOUR, now).unwrap().unwrap();
    tracker.finish(unit, claim.attempt, "done", now).unwrap();
    for refused in [["tracker", "park", "1"], ["tracker", "done", "1"]] {
        let refused = format!("{:#}", assumed(&refused).unwrap_err());
        assert!(refused.contains("done"), "{refused}");
    }
}

#[test]
fn a_planned_edit_takes_its_body_only_from_a_whole_path_it_can_read() {
    let night = Night::new();
    let mut store = crate::commands::open_store(&night.state_dir(), night.clock.now()).unwrap();
    tracker::Tracker::new(&mut store)
        .add("say hello", "", "unit", night.clock.now())
        .unwrap();
    let edit = |file: &str| {
        let words = ["1h", "--", "tracker", "edit", "1", "--body-file", file];
        night.plan(&words)
    };
    let whole = |file: &str| std::path::absolute(file).unwrap().display().to_string();
    let missing = night.dir.path().join("body.md").display().to_string();
    for (file, says) in [
        ("Cargo.toml", format!("--body-file {}", whole("Cargo.toml"))),
        (&missing, format!("cannot read the new body from {missing}")),
    ] {
        let refused = format!("{:#}", edit(file).unwrap_err());
        assert!(refused.starts_with("nothing is planned"), "{refused}");
        assert!(refused.contains(&says), "{refused}");
    }
    assert!(night.os.timers().is_empty());

    std::fs::write(&missing, "Say it twice.").unwrap();
    let planned = edit(&missing).unwrap();
    let [assumed] = &planned.assumed[..] else {
        panic!("{:?}", planned.assumed);
    };
    assert!(assumed.contains(&missing), "{assumed}");
}

#[test]
fn a_failed_command_stands_in_status_with_its_last_lines_and_news_gives_it_once() {
    let night = Night::new();
    night.plan(&["1h", "--", "down"]).unwrap();
    let before = night.status();
    assert_eq!(before.planned_commands.len(), 1);
    let shown = before.human();
    assert!(
        shown.contains("planned commands:\n  1 (down) runs at "),
        "{shown}"
    );
    assert!(shown.contains("nothing waits on the operator"), "{shown}");

    night.step(AN_HOUR);
    let output = night.state_dir().join(PLANNED_OUTPUT_DIR).join("1.out");
    let printed: String = (1..=9).map(|n| format!("line {n}\n")).collect();
    std::fs::write(&output, printed + "error: no run is open\n").unwrap();
    night.run_with(1, Err(String::from("exit status: 1")));
    let shown = night.status().human();
    assert!(shown.contains("waits on the operator:"), "{shown}");
    assert!(
        shown.contains("planned command 1 (down) failed at "),
        "{shown}"
    );
    assert!(shown.contains("exit status: 1"), "{shown}");
    assert!(
        shown.contains("    | line 9\n    | error: no run is open\n"),
        "{shown}"
    );
    assert!(!shown.contains("line 5\n"), "{shown}");
    assert!(shown.contains(&output.display().to_string()), "{shown}");
    assert!(!shown.contains("planned commands:"), "{shown}");

    let (told, cursor) = night.news(Cursor::START);
    let [(NewsKind::PlannedCommandFailed, says)] = &told[..] else {
        panic!("{told:?}");
    };
    assert!(says.contains("exit status: 1"), "{says}");
    assert_eq!(night.news(cursor).0, []);
}

#[test]
fn a_missed_command_says_when_it_should_have_run_and_why_it_did_not() {
    let night = Night::new();
    let at = night.plan(&["1h", "--", "down"]).unwrap().command.at;
    night.step(AN_HOUR * 3);
    let shown = night.status().human();
    let should_have = format!("was to run at {} and was missed", crate::up::local_time(at));
    assert!(shown.contains(&should_have), "{shown}");
    assert!(shown.contains("nothing had started it by then"), "{shown}");
    assert!(shown.contains("2h late"), "{shown}");
    assert!(night.os.timers().is_empty());
    let (told, cursor) = night.news(Cursor::START);
    let [(NewsKind::PlannedCommandMissed, says)] = &told[..] else {
        panic!("{told:?}");
    };
    assert!(says.contains(&format!("was to run at {at}")), "{says}");
    assert!(says.contains("nothing had started it by then"), "{says}");
    assert_eq!(night.news(cursor).0, []);
}

#[test]
fn a_command_that_went_wrong_stands_until_it_is_planned_again_or_dismissed() {
    let night = Night::new();
    for words in [
        &["1h", "--", "down"][..],
        &["1h", "--", "up", "--lanes", "1"],
        &["1h", "--note", "quiet", "--", "down"],
    ] {
        night.plan(words).unwrap();
    }
    assert_eq!(night.waits_on_the_owner(), Vec::<i64>::new());
    let early = night.with_ground(|ground| dismiss(ground, 1, &Acting::default()));
    let early = early.unwrap_err().to_string();
    assert!(
        early.contains("is planned") && early.contains("at cancel"),
        "{early}"
    );
    night.step(AN_HOUR * 2);
    assert_eq!(night.waits_on_the_owner(), [1, 2, 3]);

    let again = night
        .plan(&["1h", "--note", "try again", "--", "down"])
        .unwrap();
    assert_eq!(again.in_place_of, [1, 3]);
    assert_eq!(night.waits_on_the_owner(), [2]);
    assert_eq!(night.command(1).state, State::PlannedAgain);
    let overseer = Acting::new("overseer-1", "the week is spent").unwrap();
    night
        .with_ground(|ground| dismiss(ground, 2, &overseer))
        .unwrap();
    assert_eq!(night.waits_on_the_owner(), Vec::<i64>::new());
    assert_eq!(
        night.news(Cursor::START).0,
        [],
        "what is settled wakes nobody"
    );
    let listed = night.list();
    assert!(
        listed.contains("1h late"),
        "the first reason stays: {listed}"
    );
    assert!(
        listed.contains("by the operator: planned again as planned command 4"),
        "{listed}"
    );
    assert!(listed.contains("dismissed at "), "{listed}");
    assert!(
        listed.contains("by overseer-1: the week is spent"),
        "{listed}"
    );
    let twice = night.with_ground(|ground| dismiss(ground, 2, &overseer));
    assert!(twice.unwrap_err().to_string().contains("is dismissed"));
}

fn passing(variables: &[(&str, &str)]) -> Factory {
    variables.iter().fold(
        Factory::new("f").env("PATH", "/no-worker-here"),
        |factory, (name, value)| factory.env(name, value),
    )
}

fn assumptions(planned: &anyhow::Result<PlannedLine>, says: &str) -> usize {
    let assumed = &planned.as_ref().unwrap().assumed;
    assumed.iter().filter(|line| line.contains(says)).count()
}

fn assumed_in(planned: &PlannedLine, says: &[&str]) {
    let assumed = planned.assumed.join("\n");
    for says in says {
        assert!(assumed.contains(says), "{says}: {assumed}");
    }
}

#[test]
fn a_run_that_a_planned_down_or_its_stop_time_ends_refuses_no_up_after_the_next_planned_up() {
    let (a, b) = (passing(&[(MODEL, "a")]), passing(&[(MODEL, "b")]));
    for (ends_it, next_up_at) in [
        ("planned command 2 (down)", "2h"),
        ("its stop time is", "6h"),
    ] {
        let night = Night::new();
        let first = ["1h", "--", "up", "--lanes", "2", "--until", "5h"];
        night.plan_as(&a, &first).unwrap();
        night.step(AN_HOUR);
        night.fire();
        let by = ["8h", "--by", "overseer-1", "--note", "more", "--"];
        let last = [&by[..], &["up", "--lanes", "3", "--until", "9h"]].concat();
        if ends_it.contains("down") {
            night.plan(&["1h", "--", "down"]).unwrap();
        }
        let next = [next_up_at, "--", "up", "--lanes", "2"];
        night.plan_as(&b, &next).unwrap();
        let says = [
            "run 1 has ended by then, as",
            ends_it,
            "is to start another",
            MODEL,
            "`grant 1 later-stop",
        ];
        assumed_in(&night.plan_as(&b, &last).unwrap(), &says);
        let down = night.plan(&["9h", "--", "down"]).unwrap();
        assumed_in(&down, &["a run is open then. Run 1 is open now, but"]);
    }
}

#[test]
fn a_setting_an_earlier_planned_up_changes_refuses_no_later_one_and_any_other_still_does() {
    const OTHER: &str = "F_OTHER";
    let night = Night::new();
    let a = passing(&[(MODEL, "a"), (OTHER, "a")]);
    let b = passing(&[(MODEL, "b"), (OTHER, "a")]);
    let neither = passing(&[(MODEL, "b"), (OTHER, "b")]);
    night
        .plan_as(&a, &["1h", "--", "up", "--lanes", "2"])
        .unwrap();
    night.step(AN_HOUR);
    night.fire();
    let up = ["3h", "--", "up", "--lanes", "3"];
    night.plan_as(&b, &up).unwrap_err();
    let first = ["2h", "--", "up", "--change-setting", MODEL];
    night.plan_as(&b, &first).unwrap();
    for shell in [&a, &b] {
        let planned = night.plan_as(shell, &up).unwrap();
        assumed_in(
            &planned,
            &["planned command 2 (up", "has changed F_MODEL by then"],
        );
    }
    let refused = format!("{:#}", night.plan_as(&neither, &up).unwrap_err());
    assert!(refused.contains(OTHER), "{refused}");
}

#[test]
fn a_grant_that_an_earlier_planned_up_makes_needless_or_needed_is_assumed() {
    let up_by_the_overseer = |earlier: Option<&str>, until: &str| {
        let night = Night::new();
        night.opens_a_run(&tracker::Up {
            until: tracker::StopTime::At(night.clock.now() + AN_HOUR * 9),
            ..two_lanes()
        });
        if let Some(earlier) = earlier {
            let words = ["1h", "--", "up", "--until", earlier];
            night.plan(&words).unwrap();
        }
        let by = ["4h", "--by", "overseer-1", "--note", "more", "--"];
        night.plan(&[&by[..], &["up", "--until", until]].concat())
    };
    let grant = "`grant 1 later-stop";
    up_by_the_overseer(None, "6h").unwrap_err();
    assert_eq!(assumptions(&up_by_the_overseer(None, "4h"), grant), 0);
    let needless = up_by_the_overseer(Some("9h"), "6h").unwrap();
    assumed_in(&needless, &["has changed run 1 by then", grant]);
    let needed = up_by_the_overseer(Some("5h"), "4h").unwrap();
    assumed_in(&needed, &["this is allowed then, though not once", grant]);
    let over = up_by_the_overseer(Some("2h"), "6h").unwrap();
    assumed_in(
        &over,
        &["run 1 has ended by then, as its stop time is", grant],
    );
}

#[test]
fn keep_settings_asks_for_the_github_sign_in_with_the_variables_of_the_run() {
    let night = Night::new();
    let kept = ["2h", "--", "up", "--keep-settings"];
    let with_token = passing(&[("GH_TOKEN", "synthetic")]);
    night
        .plan_as(&with_token, &["1h", "--", "up", "--lanes", "1"])
        .unwrap();
    night.step(AN_HOUR);
    night.fire();
    let without = night.asks_gh(passing(&[]));
    night.plan_as(&without, &kept).unwrap();
    let refused = night
        .plan_as(&without, &["2h", "--", "up", "--lanes", "1"])
        .unwrap_err();
    assert!(
        format!("{refused:#}").contains("gh auth login"),
        "{refused:#}"
    );
    let changed = [&kept[..], &["--change-setting", "GH_TOKEN"]].concat();
    let refused = night.plan_as(&without, &changed).unwrap_err();
    assert!(
        format!("{refused:#}").contains("gh auth login"),
        "{refused:#}"
    );
}

impl Night {
    fn ran(&self, factory: &Factory, up: &[&str]) {
        self.plan_as(factory, &[&["1h", "--", "up"][..], up].concat())
            .unwrap();
        self.step(AN_HOUR);
        self.fire();
    }

    fn ends_the_run(&self) {
        let mut store = crate::commands::open_store(&self.state_dir(), self.clock.now()).unwrap();
        let mut runs = tracker::Runs::new(&mut store);
        let run = runs.open_run().unwrap().unwrap();
        assert!(runs.close(&run, || self.clock.now()).unwrap());
    }

    fn tries(&self, factory: &Factory, words: &[&str]) -> anyhow::Result<PlannedLine> {
        let planned = self.plan_as(factory, words)?;
        self.with_ground(|ground| cancel(ground, planned.command.id, &Acting::default()))?;
        Ok(planned)
    }

    fn asks_gh(&self, factory: Factory) -> Factory {
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(self.dir.path())
            .status()
            .unwrap();
        assert!(git.success());
        let program = self.dir.path().join("gh");
        os::write_program(&program, "#!/bin/sh\ntest -n \"$GH_TOKEN\"\n").unwrap();
        factory.needs_github_sign_in().gh(lane::Gh {
            program,
            ..lane::Gh::on(super::SystemClock)
        })
    }
}

const LIKE_LAST: [&str; 4] = ["2h", "--", "up", "--like-last"];
const TOKEN: &str = "F_API_TOKEN";

#[test]
fn an_up_like_the_last_run_says_what_it_assumes_of_a_run_that_has_yet_to_end() {
    let shell = passing(&[]);
    let night = Night::new();
    let before_any = night.tries(&shell, &LIKE_LAST).unwrap();
    assumed_in(&before_any, &["a run has started and ended here by then"]);

    let night = Night::new();
    let had_a_secret = passing(&[(TOKEN, "synthetic")]);
    night.ran(&had_a_secret, &["--lanes", "1"]);
    let beside_one = night.tries(&had_a_secret, &LIKE_LAST).unwrap();
    let as_it_stands = "Run 1 is still open, and as it stands now nothing does";
    assumed_in(
        &beside_one,
        &["no run is open then", "Run 1 is open now", as_it_stands],
    );
    night.plan_as(&shell, &["1h", "--", "down"]).unwrap();
    let after_down = night.tries(&had_a_secret, &LIKE_LAST).unwrap();
    assert_eq!(after_down.assumed.len(), 1, "{:?}", after_down.assumed);
    assumed_in(&after_down, &[as_it_stands]);
    let without = night.tries(&shell, &LIKE_LAST).unwrap();
    assumed_in(
        &without,
        &["stands now this is refused", "does not pass them", TOKEN],
    );

    let up = ["90m", "--", "up", "--lanes", "1", "--until", "15m"];
    night.plan_as(&shell, &up).unwrap();
    let after_another = night.tries(&shell, &LIKE_LAST).unwrap();
    assert_eq!(
        after_another.assumed.len(),
        1,
        "{:?}",
        after_another.assumed
    );
    assumed_in(&after_another, &["That run has not started yet"]);
}

#[test]
fn an_up_like_a_last_run_that_had_a_secret_is_planned_only_from_a_shell_that_has_it() {
    let night = Night::new();
    let whole = passing(&[(MODEL, "a"), (TOKEN, "synthetic")]);
    night.ran(&whole, &["--lanes", "1"]);
    night.ends_the_run();
    let without = passing(&[(MODEL, "b")]);
    let refused = format!("{:#}", night.tries(&without, &LIKE_LAST).unwrap_err());
    assert!(refused.starts_with("nothing is planned"), "{refused}");
    assert!(
        refused.contains("does not pass them") && refused.contains(TOKEN),
        "{refused}"
    );
    assert!(night.os.timers().is_empty());

    let left_out = [&LIKE_LAST[..], &["--change-setting", TOKEN]].concat();
    let planned = night.tries(&without, &left_out).unwrap();
    assert_eq!(planned.assumed, Vec::<String>::new());
    let with_it = passing(&[(MODEL, "b"), (TOKEN, "synthetic")]);
    let planned = night.tries(&with_it, &LIKE_LAST).unwrap();
    assert_eq!(planned.assumed, Vec::<String>::new());
    let lacks_the_model = passing(&[(TOKEN, "synthetic")]);
    let planned = night.tries(&lacks_the_model, &LIKE_LAST).unwrap();
    assumed_in(&planned, &["still passes on F_MODEL then"]);
}

#[test]
fn an_up_like_a_last_run_is_not_planned_without_its_kinds_or_the_github_sign_in() {
    let night = Night::new();
    let docs = passing(&[]).lane("docs", |_| Ok(lane::Took::Nothing(tracker::Wait::Empty)));
    night.opens_a_run(&tracker::Up {
        kinds: Some(vec![String::from("docs")]),
        ..two_lanes()
    });
    night.ends_the_run();
    night.tries(&docs, &LIKE_LAST).unwrap();
    let refused = night.plan_as(&passing(&[]), &LIKE_LAST).unwrap_err();
    let refused = format!("{refused:#}");
    assert!(refused.contains("a lane of kind docs"), "{refused}");

    let night = Night::new();
    night.ran(&passing(&[("GH_TOKEN", "synthetic")]), &["--lanes", "1"]);
    night.ends_the_run();
    let signed_in = night.asks_gh(passing(&[("GH_TOKEN", "synthetic")]));
    night.tries(&signed_in, &LIKE_LAST).unwrap();
    let left_out = [&LIKE_LAST[..], &["--change-setting", "GH_TOKEN"]].concat();
    let signed_out = night.asks_gh(passing(&[]));
    let refused = night.tries(&signed_out, &left_out).unwrap_err();
    let refused = format!("{refused:#}");
    assert!(refused.contains("gh auth login"), "{refused}");
}

#[test]
fn keep_settings_leaves_the_program_of_the_worker_this_shell_chooses_to_the_up_at_its_time() {
    fn nothing(_: &mut lane::Cx<'_>, _: &tracker::Unit) -> Result<lane::Outcome, lane::Stop> {
        Ok(lane::Outcome::finished(String::new()))
    }
    let night = Night::new();
    let plain = ["1h", "--", "up", "--lanes", "1"];
    night.plan_as(&passing(&[]), &plain).unwrap();
    night.step(AN_HOUR);
    night.fire();
    let works = || {
        passing(&[])
            .program("unit", nothing)
            .worker(lane::Codex::new("example"))
    };
    let kept = ["2h", "--", "up", "--keep-settings"];
    night.plan_as(&works(), &kept).unwrap();
    let declares = works().requires("fake-worker");
    for (factory, words, missing) in [
        (works(), &plain[..], "the factory requires codex"),
        (declares, &kept, "the factory requires fake-worker"),
    ] {
        let refused = night.plan_as(&factory, words).unwrap_err();
        let refused = format!("{refused:#}");
        assert!(refused.contains(missing), "{words:?}: {refused}");
    }
}

#[test]
fn a_goal_lane_that_does_not_stand_in_the_open_run_or_already_does_is_assumed() {
    let night = Night::new();
    night.opens_a_run(&two_lanes());
    let mut store = crate::commands::open_store(&night.state_dir(), night.clock.now()).unwrap();
    let owner = Acting::new("owner", "the checks are slow").unwrap();
    let mut runs = tracker::Runs::new(&mut store).acting(&owner);
    let new = tracker::NewGoalLane {
        name: "trim",
        label: "slow",
        kind: None,
        goal: "under a minute",
        reading: None,
    };
    runs.start_goal_lane(&new, night.clock.now()).unwrap();
    let assumed = |words: &[&str]| {
        let words = [&["2h", "--note", "x", "--", "goal-lane"][..], words].concat();
        night.plan(&words).unwrap().assumed.join("\n")
    };
    let start = |name| {
        assumed(&[
            "start", name, "--label", "slow", "--goal", "g", "--note", "x",
        ])
    };
    let there = "run 1 has no goal lane trmi; its goal lanes: trim";
    for (words, fits) in [
        (&["end", "trim"][..], true),
        (&["reading", "trim", "3"], true),
        (&["goal", "trim", "g", "--note", "x"], true),
        (&["end", "trmi"], false),
        (&["reading", "trmi", "3"], false),
        (&["goal", "trmi", "g", "--note", "x"], false),
    ] {
        let assumed = assumed(words);
        let says = if fits { "" } else { there };
        assert!(
            assumed.contains(says) && assumed.is_empty() == fits,
            "{words:?}: {assumed}"
        );
    }
    assert_eq!(start("other"), "");
    assert!(start("trim").contains("goal lane trim has ended by then"));
    runs.end_goal_lane("trim", night.clock.now()).unwrap();
    assert!(assumed(&["end", "trim"]).contains("is ending now"));
    night.plan(&["1h", "--", "down"]).unwrap();
    assert!(assumed(&["end", "trim"]).contains("that run has a goal lane trim then"));
}

#[test]
fn a_clear_of_settings_where_nothing_is_set_is_assumed_or_refused_when_nothing_can_be() {
    let night = Night::new();
    night.opens_a_run(&two_lanes());
    let now = night.clock.now();
    let mut store = crate::commands::open_store(&night.state_dir(), now).unwrap();
    let mut tracker = tracker::Tracker::new(&mut store);
    let unit = tracker.add("say hello", "", "unit", now).unwrap();
    let clear = |of: &[&str]| {
        let words = [&["1h", "--note", "x", "--", "settings", "clear"][..], of].concat();
        night.plan(&words).map(|planned| planned.assumed.join("\n"))
    };
    for of in [&[][..], &["--unit", "1"]] {
        let assumed = clear(of).unwrap();
        assert!(
            assumed.contains("what this clears is set by then"),
            "{of:?}: {assumed}"
        );
    }
    let unknown = format!("{:#}", clear(&["--kind", "nope"]).unwrap_err());
    assert!(unknown.contains("kind nope"), "{unknown}");
    let claim = tracker.claim("lane-1", AN_HOUR, now).unwrap().unwrap();
    tracker.finish(unit, claim.attempt, "done", now).unwrap();
    clear(&["--unit", "1"]).unwrap_err();
    let effort = tracker::NewSetting {
        worker: None,
        value: tracker::SettingValue::Effort(tracker::Effort::Low),
    };
    let owner = Acting::new("owner", "cheaper").unwrap();
    tracker::Runs::new(&mut store)
        .acting(&owner)
        .set(tracker::SetFor::OpenRun, &[effort], now)
        .unwrap();
    assert_eq!(clear(&["--effort"]).unwrap(), "");
    assert!(clear(&["--model"]).unwrap().contains("effort low"));
}

#[test]
fn exempt_unexempt_and_prioritize_take_an_issue_with_no_unit_and_refuse_what_no_time_changes() {
    let night = Night::new();
    let factory = passing(&[]).issue_lane(
        "issues",
        lane::IssueQueue {
            kind: "k",
            label: "l",
            repository: |_| Ok(String::from("o/r")),
            prerequisites: None,
            holds: None,
        },
    );
    let plan = |words: &[&str]| {
        let words = [&["1h", "--", "tracker"][..], words].concat();
        night
            .plan_as(&factory, &words)
            .map(|planned| planned.assumed.join("\n"))
            .map_err(|refused| format!("{refused:#}"))
    };
    let exempt = |name| plan(&["exempt", name, "--note", "x"]);
    assert_eq!(plan(&["prioritize", "o/r#7", "5"]).unwrap(), "");
    assert_eq!(exempt("o/r#7").unwrap(), "");
    assert!(
        plan(&["unexempt", "o/r#7"])
            .unwrap()
            .contains("is not exempt")
    );
    for refused in [
        exempt("x/y#7"),
        plan(&["unexempt", "x/y#7"]),
        plan(&["prioritize", "x/y#7", "5"]),
    ] {
        let refused = refused.unwrap_err();
        assert!(
            refused.contains("no lane of this factory takes issues of x/y"),
            "{refused}"
        );
    }
    let unsaid = plan(&["exempt", "o/r#7", "--note", " "]).unwrap_err();
    assert!(unsaid.contains("add --note WHY"), "{unsaid}");
    assert!(exempt("5").unwrap().contains("unit 5 is there then"));
    assert!(
        plan(&["prioritize", "5", "1"])
            .unwrap()
            .contains("unit 5 is there then")
    );

    assert_eq!(plan(&["park", "o/r#7", "--for", "12h"]).unwrap(), "");
    assert!(plan(&["unpark", "o/r#7"]).unwrap().contains("not parked"));

    let now = night.clock.now();
    let mut store = crate::commands::open_store(&night.state_dir(), now).unwrap();
    let owner = Acting::new("owner", "it cannot wait").unwrap();
    let mut tracker = tracker::Tracker::new(&mut store).acting(&owner);
    let key = lane::issue_key("o/r", 7);
    tracker.exempt(&key, now).unwrap();
    let refused = exempt("o/r#7").unwrap();
    assert!(
        refused.contains("already exempt") && refused.contains("by the operator: it cannot wait"),
        "{refused}"
    );
    assert_eq!(plan(&["unexempt", "o/r#7"]).unwrap(), "");
    let new = tracker::NewUnit {
        title: "say hello",
        kind: "unit",
        ..tracker::NewUnit::default()
    };
    tracker.park_issue(&key, None, now).unwrap();
    assert_eq!(plan(&["unpark", "o/r#7"]).unwrap(), "");
    let unit = tracker.ensure_outside(&key, &new, now).unwrap().id();
    let refused = plan(&["park", "o/r#7", "--for", "12h"]).unwrap_err();
    assert!(refused.contains("without --for"), "{refused}");
    let claim = tracker.claim("lane-1", AN_HOUR, now).unwrap().unwrap();
    tracker.finish(unit, claim.attempt, "done", now).unwrap();
    for name in ["o/r#7", "1"] {
        let refused = exempt(name).unwrap_err();
        assert!(refused.contains("there is nothing to exempt"), "{refused}");
    }
}
