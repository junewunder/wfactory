use std::cell::Cell;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use lane::{Keeper, Member, MemberTag};
use machines::Machine as _;
use os::{End, How, Observed};
use test_services::Scripted;
use tracker::{NewGoalLane, Run, RunId, Runs, Up};

use super::Factory;
use super::restart::Machine;
use super::up::tests::Sleeps;
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::open_store;
use crate::output::Render;
use crate::up::{COMES_BACK_WITHIN, RestartedLine};

const BEGAN: Timestamp = Timestamp::UNIX_EPOCH;

struct Fleet {
    dir: tempfile::TempDir,
    os: Scripted,
    waited_until: Cell<Timestamp>,
}

impl Fleet {
    fn of_three_lanes() -> Fleet {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let os = Scripted::new();
        os.on_start(|_| {
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }]
        });
        os.on_stop(|_| Some(Observed::Absent));
        let fleet = Fleet {
            dir,
            os,
            waited_until: Cell::new(BEGAN),
        };
        let up = Up {
            lanes: Some(3),
            ..Up::default()
        };
        Runs::new(&mut fleet.store()).up(&up, BEGAN).unwrap();
        fleet.keeper_looks(BEGAN);
        fleet
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn store(&self) -> store::Store {
        open_store(&self.state_dir(), BEGAN).unwrap()
    }

    fn run(&self) -> Run {
        Runs::new(&mut self.store()).open_run().unwrap().unwrap()
    }

    fn jobs_of(&self, seat: u32) -> Vec<jobs::Job> {
        let mut jobs = jobs::Jobs::new(&mut self.store(), &self.os)
            .tagged_from("run")
            .unwrap();
        jobs.retain(|job| {
            let tag = job.tag.as_deref().and_then(MemberTag::parse);
            tag.is_some_and(|tag| tag.seat == seat)
        });
        jobs
    }

    fn keeper_looks(&self, now: Timestamp) {
        let build = os::Build::running().unwrap();
        let (dir, output_dir) = (self.dir.path(), self.state_dir().join(lane::JOBS_DIR));
        let launch = |member: Member, _: &Run| jobs::Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("member"), member.to_string()],
            dir: dir.to_path_buf(),
            env: Default::default(),
            output_dir: output_dir.clone(),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: None,
            tag: None,
        };
        let clock = lane::VirtualClock::new(now);
        let file_build = |_: &std::path::Path| Ok(build.clone());
        Keeper::new(
            &mut self.store(),
            &self.os,
            &clock,
            &launch,
            build.clone(),
            &file_build,
        )
        .keep(&mut || Ok(()))
        .unwrap();
    }

    fn dies(&self, seat: u32) {
        let job = self.jobs_of(seat).pop().unwrap();
        self.os.set(
            &job.name,
            Observed::Ended(End {
                how: How::Signaled { signal: 9 },
                ended_at: None,
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            }),
        );
    }

    fn looks(&self, seat: u32, now: Timestamp) {
        let run = self.run().id;
        let mut store = self.store();
        Runs::new(&mut store)
            .ran_its_first_look(run, seat, "the new process", || now)
            .unwrap();
    }

    fn restarts(
        &self,
        names: &[&str],
        meanwhile: &dyn Fn(Timestamp),
    ) -> Result<RestartedLine, String> {
        let words = [&["f", "restart", "--note", "it hangs"], names].concat();
        let cli = FactoryCli::try_parse_from(words).unwrap();
        let FactoryCommand::Restart(args) = &cli.command else {
            panic!("{cli:?} restarts nothing");
        };
        let clock = Sleeps {
            now: Cell::new(BEGAN),
            on_sleep: meanwhile,
        };
        let machine = Machine {
            services: &self.os,
            jobs: &self.os,
            clock: &clock,
        };
        let acting = cli.acting().unwrap();
        let line = Factory::new("f")
            .restarts(&machine, args, &acting, &self.state_dir())
            .map_err(|error| format!("{error:#}"));
        self.waited_until.set(clock.now.get());
        line
    }
}

#[test]
fn a_restart_ends_once_each_new_process_ran_its_first_look() {
    let fleet = Fleet::of_three_lanes();
    let sleeps = Cell::new(0);
    let line = fleet
        .restarts(&["2", "lane-2", "lander"], &|now| {
            sleeps.set(sleeps.get() + 1);
            fleet.keeper_looks(now);
            if sleeps.get() == 2 {
                fleet.looks(2, now);
            }
            if sleeps.get() == 4 {
                fleet.looks(lane::LANDER_SEAT, now);
            }
        })
        .unwrap();
    assert_eq!(sleeps.get(), 4);
    assert_eq!(line.exit_code(), ExitCode::SUCCESS, "{line:?}");
    let names: Vec<&str> = line.members.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(
        names.len(),
        2,
        "one named twice is restarted once: {names:?}"
    );
    assert!(names.contains(&"lane-2") && names.contains(&"lander"));
    let started: Vec<usize> = [lane::LANDER_SEAT, 1, 2, 3]
        .map(|seat| fleet.jobs_of(seat).len())
        .to_vec();
    assert_eq!(started, [2, 1, 2, 1], "only the named ones are replaced");
    let new = fleet.jobs_of(2).pop().unwrap().name.to_string();
    assert!(
        line.human()
            .contains(&format!("lane-2 came back: its new process {new}")),
        "{}",
        line.human()
    );
}

#[test]
fn a_new_process_that_dies_at_once_did_not_come_back_and_the_line_says_what_it_printed() {
    let fleet = Fleet::of_three_lanes();
    let line = fleet
        .restarts(&["2"], &|now| {
            fleet.keeper_looks(now);
            let jobs = fleet.jobs_of(2);
            let [_, new] = jobs.as_slice() else {
                return;
            };
            if new.state.is_final() {
                return;
            }
            std::fs::write(&new.spec.output, "Error: no such branch\n").unwrap();
            fleet.os.set(
                &new.name,
                Observed::Ended(End {
                    how: How::Exited { code: 1 },
                    ended_at: None,
                    memory_peak: None,
                    cpu_ns: None,
                    timed_out: false,
                    asleep: None,
                }),
            );
        })
        .unwrap();
    assert_eq!(line.exit_code(), ExitCode::from(1), "{line:?}");
    let said = line.human();
    assert!(
        said.starts_with("lane-2 did not come back: its new process ended before its first look")
            && said.contains("Error: no such branch"),
        "{said}"
    );
    assert!(fleet.waited_until.get() < BEGAN + COMES_BACK_WITHIN);
}

#[test]
fn a_restart_says_after_a_minute_what_it_still_waits_for() {
    let fleet = Fleet::of_three_lanes();
    let says = |line: RestartedLine| {
        assert_eq!(line.exit_code(), ExitCode::from(1), "{line:?}");
        assert_eq!(fleet.waited_until.get(), BEGAN + COMES_BACK_WITHIN);
        line.human()
    };
    let without_a_keeper = says(fleet.restarts(&["1"], &|_| {}).unwrap());
    assert!(
        without_a_keeper.contains("its old process has not ended yet"),
        "{without_a_keeper}"
    );
    let hangs = says(
        fleet
            .restarts(&["1"], &|now| fleet.keeper_looks(now))
            .unwrap(),
    );
    assert!(hangs.contains("has not run its first look yet"), "{hangs}");
}

#[test]
fn an_unknown_name_restarts_nothing_and_lists_the_lanes_there_are() {
    let fleet = Fleet::of_three_lanes();
    let before = fleet.run();
    for unknown in ["7", "lane-7", "stack-lander", "main"] {
        let refused = fleet
            .restarts(&["1", unknown], &|_| panic!("it waited"))
            .unwrap_err();
        assert!(
            refused.contains(&format!("has no {unknown} to start again. It has")),
            "{refused}"
        );
        for there in ["lander", "lane-1", "lane-2", "lane-3"] {
            assert!(refused.contains(there), "{refused}");
        }
    }
    assert_eq!(fleet.run(), before);
}

#[test]
fn a_goal_lane_is_restarted_by_its_own_name() {
    let fleet = Fleet::of_three_lanes();
    let goal = NewGoalLane {
        name: "trim-tests",
        label: "slow",
        kind: None,
        goal: "under 1475",
        reading: None,
    };
    Runs::new(&mut fleet.store())
        .acting(&tracker::Acting::new("overseer-2", "a guess").unwrap())
        .start_goal_lane(&goal, BEGAN)
        .unwrap();
    fleet.keeper_looks(BEGAN);
    let seat = fleet.run().goal_lanes[0].seat;
    let line = fleet
        .restarts(&["trim-tests"], &|now| {
            fleet.keeper_looks(now);
            fleet.looks(seat, now);
        })
        .unwrap();
    assert_eq!(line.exit_code(), ExitCode::SUCCESS, "{line:?}");
    assert!(line.members[0].name.starts_with("trim-tests"), "{line:?}");
    assert_eq!(fleet.jobs_of(seat).len(), 2);
}

#[test]
fn without_an_open_run_there_is_nothing_to_restart() {
    let fleet = Fleet::of_three_lanes();
    let id: RunId = fleet.run().id;
    let mut store = fleet.store();
    let mut runs = Runs::new(&mut store);
    let run = runs.down(Some(SignedDuration::ZERO), BEGAN).unwrap();
    assert_eq!(run.id, id);
    assert!(runs.close(&run, || BEGAN).unwrap());
    let refused = fleet
        .restarts(&["1"], &|_| panic!("it waited"))
        .unwrap_err();
    assert!(refused.contains("no run"), "{refused}");
}

#[test]
fn a_run_on_another_wf_build_is_restarted_only_by_its_own() {
    let fleet = Fleet::of_three_lanes();
    let another = os::Build::parse(&"a".repeat(64)).unwrap();
    let mut store = fleet.store();
    Runs::new(&mut store)
        .move_to_build(&fleet.run(), &another, || BEGAN)
        .unwrap();
    let before = fleet.run();
    let copies = fleet.state_dir().join("run").join(another.hex());
    std::fs::create_dir_all(&copies).unwrap();
    let copy = copies.join("f");
    std::fs::write(&copy, "").unwrap();
    let refused = fleet
        .restarts(&["1"], &|_| panic!("it waited"))
        .unwrap_err();
    let runs_own = format!("run {} restart", copy.display());
    assert!(refused.contains(&runs_own), "{refused}");
    assert_eq!(fleet.run(), before);
}

#[test]
fn a_lander_left_down_is_restarted_past_the_stop_time_while_the_keeper_would_start_it() {
    let fleet = Fleet::of_three_lanes();
    let half_an_hour = SignedDuration::from_mins(30);
    let mut store = fleet.store();
    tracker::Tracker::new(&mut store)
        .add("write a draft", "Write a draft.", "unit", BEGAN)
        .unwrap();
    tracker::Tracker::new(&mut store)
        .claim("lane-1", half_an_hour, BEGAN)
        .unwrap()
        .unwrap();
    Runs::new(&mut store)
        .down(Some(half_an_hour), BEGAN)
        .unwrap();
    for lane in [2, 3] {
        fleet.dies(lane);
    }
    for _ in 0..2 {
        fleet.dies(lane::LANDER_SEAT);
        fleet.keeper_looks(BEGAN);
    }
    assert!(fleet.run().left_down.contains_key(&lane::LANDER_SEAT));
    let starts = fleet.jobs_of(lane::LANDER_SEAT).len();
    let refused = fleet
        .restarts(&["lander", "2"], &|_| panic!("it waited"))
        .unwrap_err();
    assert!(
        refused.ends_with("has no 2 to start again. It has lane-1, lander"),
        "{refused}"
    );
    let line = fleet
        .restarts(&["lander"], &|now| {
            fleet.keeper_looks(now);
            assert_eq!(fleet.jobs_of(lane::LANDER_SEAT).len(), starts + 1);
            fleet.looks(lane::LANDER_SEAT, now);
        })
        .unwrap();
    assert_eq!(line.exit_code(), ExitCode::SUCCESS, "{line:?}");
}

#[test]
fn a_lane_left_down_that_the_run_no_longer_has_is_refused_and_stays_as_it_was() {
    let fleet = Fleet::of_three_lanes();
    for _ in 0..2 {
        fleet.dies(3);
        fleet.keeper_looks(BEGAN);
    }
    let id = fleet.run().id;
    Runs::new(&mut fleet.store())
        .resize(id, 3, 2, BEGAN)
        .unwrap();
    let before = fleet.run();
    assert!(before.left_down.contains_key(&3));
    let refused = fleet
        .restarts(&["3"], &|_| panic!("it waited"))
        .unwrap_err();
    assert!(
        refused.ends_with("has no 3 to start again. It has lane-1, lane-2, lander"),
        "{refused}"
    );
    assert_eq!(fleet.run(), before);
}
