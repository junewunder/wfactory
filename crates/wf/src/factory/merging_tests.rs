use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use lane::{Keeper, Member, MemberTag};
use machines::Machine as _;
use os::{End, FoundProgram, How, Observed};
use test_services::{MadeOnce, Scripted};
use tracker::{Acting, Run, Runs, STACK_LANDER_SEAT};

use super::Factory;
use super::merging::{Here, There};
use super::up::tests::{Sleeps, up_of};
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::open_store;
use crate::merging::{Answer, Asked, FromWas, MergesHere};
use crate::on_machine::Heard;

const BEGAN: Timestamp = Timestamp::UNIX_EPOCH;
const SIGNED_IN: &str = "#!/bin/sh\nexit 0\n";
const SIGNED_OUT: &str = "#!/bin/sh\nexit 1\n";

fn git(dir: &Path, args: &[&str]) {
    let ran = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
}

fn ended(code: i32) -> Observed {
    Observed::Ended(End {
        how: How::Exited { code },
        ended_at: None,
        memory_peak: None,
        cpu_ns: None,
        timed_out: false,
        asleep: None,
    })
}

struct Merger {
    dir: tempfile::TempDir,
    os: Scripted,
    factory: Factory,
    looks_in_a_gate: Cell<u32>,
}

impl Merger {
    fn without_a_run() -> Merger {
        let dir = tempfile::tempdir().unwrap();
        static WITH_A_REMOTE: MadeOnce = MadeOnce::new();
        WITH_A_REMOTE
            .put_in(dir.path(), |dir| {
                git(dir, &["init", "-q", "-b", "main"]);
                git(dir, &["init", "-q", "--bare", "remote"]);
                git(dir, &["remote", "add", "origin", "./remote"]);
            })
            .unwrap();
        let program = dir.path().join("gh");
        os::write_program(&program, SIGNED_IN).unwrap();
        let gate = lane::RunCheck {
            name: String::from("suite"),
            command: vec![String::from("run-suite")],
            time_limit: SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: lane::MustRunTests::OnATarget,
        };
        let os = Scripted::new();
        os.on_start(|_| {
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }]
        });
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        Merger {
            factory: Factory::new("f")
                .env("PATH", "/no-worker-here")
                .stack_lander(gate, "gate")
                .gh(lane::Gh {
                    program,
                    ..lane::Gh::on(super::SystemClock)
                }),
            dir,
            os,
            looks_in_a_gate: Cell::new(0),
        }
    }

    fn with(words: &[&str]) -> Merger {
        let merger = Merger::without_a_run();
        merger.up(words);
        merger.keeper_looks(BEGAN);
        merger
    }

    fn merging() -> Merger {
        let merger = Merger::with(&["--lanes", "2", "--until", "8h", "--stack-lander"]);
        assert!(merger.has_a_stack_lander());
        merger
    }

    fn up(&self, words: &[&str]) {
        up_of(&self.factory, &self.os, self.dir.path(), words).unwrap();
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

    fn stack_landers(&self) -> Vec<jobs::Job> {
        let mut store = self.store();
        let mut jobs = jobs::Jobs::new(&mut store, &self.os)
            .tagged_from("run")
            .unwrap();
        jobs.retain(|job| {
            let tag = job.tag.as_deref().and_then(MemberTag::parse);
            tag.is_some_and(|tag| tag.seat == STACK_LANDER_SEAT)
        });
        jobs
    }

    fn has_a_stack_lander(&self) -> bool {
        self.stack_landers().iter().any(|job| !job.state.is_final())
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
        let file_build = |_: &Path| Ok(build.clone());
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

    fn stack_lander_looks(&self) {
        let Some(job) = self
            .stack_landers()
            .pop()
            .filter(|job| !job.state.is_final())
        else {
            return;
        };
        if self.looks_in_a_gate.get() > 0 {
            self.looks_in_a_gate.set(self.looks_in_a_gate.get() - 1);
            return;
        }
        let mut store = self.store();
        let kept_by = crate::stack_lander::KeptBy {
            run: Runs::new(&mut store).open_run().unwrap().unwrap().id,
            build: os::Build::running().unwrap(),
            started_at: None,
        };
        if kept_by.lets_go(&mut store).unwrap().is_some() {
            self.os
                .set(&job.name, ended(i32::from(os::LOOK_AGAIN_EXIT)));
        }
    }

    fn passes_time(&self, now: Timestamp) {
        self.stack_lander_looks();
        self.keeper_looks(now);
    }

    fn hears(&self, asked: Asked) -> anyhow::Result<Answer> {
        let acting = Acting::new("overseer-2", "den goes home").unwrap();
        let mut words = vec![String::from("f")];
        words.extend(asked.words(&acting, "attic"));
        let cli = FactoryCli::try_parse_from(words)?;
        assert_eq!(cli.acting()?, acting);
        assert!(cli.global.json);
        let FactoryCommand::StopMerging(args) = &cli.command else {
            panic!("{cli:?} does not stop merging");
        };
        let said = self
            .factory
            .stop_merging(&self.os, args, &acting, &self.state_dir(), BEGAN)?;
        Answer::of("den", Heard::Said(serde_json::to_vec(&said)?))
    }
}

fn unanswered() -> anyhow::Result<Answer> {
    Ok(Answer::NoAnswer {
        why: String::from("No route to host"),
    })
}

struct Pair {
    den: Merger,
    attic: Merger,
    said: RefCell<Vec<String>>,
}

impl Pair {
    fn new() -> Pair {
        Pair::of(Merger::merging(), Merger::with(&["--lanes", "3"]))
    }

    fn of(den: Merger, attic: Merger) -> Pair {
        Pair {
            den,
            attic,
            said: RefCell::default(),
        }
    }

    fn landers(&self) -> (bool, bool) {
        let landers = (
            self.den.has_a_stack_lander(),
            self.attic.has_a_stack_lander(),
        );
        assert_ne!(landers, (true, true), "both merge");
        landers
    }

    fn hands_over(
        &self,
        off_for_good: bool,
        asks: &dyn Fn(Asked) -> anyhow::Result<Answer>,
    ) -> Result<MergesHere, String> {
        let on_sleep = |now| {
            self.den.passes_time(now);
            if Runs::new(&mut self.attic.store())
                .open_run()
                .unwrap()
                .is_some()
            {
                self.attic.passes_time(now);
            }
            self.landers();
        };
        self.attic
            .factory
            .takes_over_merging(
                &Here {
                    services: &self.attic.os,
                    jobs: &self.attic.os,
                    clock: &Sleeps {
                        now: Cell::new(BEGAN),
                        on_sleep: &on_sleep,
                    },
                    root: self.attic.dir.path(),
                    state_dir: &self.attic.state_dir(),
                    machine: "attic",
                },
                &There {
                    name: "den",
                    off_for_good,
                    asks,
                },
                &Acting::default(),
                &|line| self.said.borrow_mut().push(line.to_owned()),
            )
            .map_err(|error| format!("{error:#}"))
    }

    fn hands_over_and_says_what_was_there(&self) -> FromWas {
        self.hands_over(false, &|asked| self.den.hears(asked))
            .unwrap()
            .from_was
    }
}

fn beside_the_stack_lander(run: Run) -> Run {
    Run {
        stack_lander: false,
        ..run
    }
}

#[test]
fn the_second_machine_starts_its_stack_lander_only_after_the_firsts_has_ended_its_gate() {
    let pair = Pair::new();
    let before = [&pair.den, &pair.attic].map(|machine| beside_the_stack_lander(machine.run()));
    pair.den.looks_in_a_gate.set(5);
    let merges = pair
        .hands_over(false, &|asked| pair.den.hears(asked))
        .unwrap();
    assert_eq!(merges.from_was, FromWas::Ended);
    assert_eq!(pair.landers(), (false, true));
    assert_eq!(pair.den.looks_in_a_gate.get(), 0);
    assert!(pair.den.os.stops().is_empty(), "its gate was cut off");
    assert_eq!(
        pair.said.take(),
        ["waiting for the stack lander on den to end"]
    );
    assert_eq!(
        (pair.den.run().stack_lander, pair.attic.run().stack_lander),
        (false, true)
    );
    let after = [&pair.den, &pair.attic].map(|machine| beside_the_stack_lander(machine.run()));
    assert_eq!(after, before, "only who merges changed");
}

#[test]
fn a_machine_that_cannot_merge_leaves_the_other_merging() {
    let signed_out = Merger::with(&["--lanes", "1"]);
    os::write_program(signed_out.dir.path().join("gh"), SIGNED_OUT).unwrap();
    let mut no_gate = Merger::with(&["--lanes", "1"]);
    no_gate.factory = Factory::new("f").env("PATH", "/no-worker-here");
    let no_program = Merger::with(&["--lanes", "1"]);
    no_program
        .os
        .find_programs_with(|_, program, _| match program {
            "run-suite" => FoundProgram::Nowhere,
            _ => FoundProgram::Runnable,
        });
    let stopping = Merger::with(&["--lanes", "1"]);
    Runs::new(&mut stopping.store()).down(None, BEGAN).unwrap();
    for (attic, why) in [
        (Merger::without_a_run(), "no run is open"),
        (signed_out, "gh auth login"),
        (no_gate, "lands no stacks"),
        (no_program, "run-suite"),
        (stopping, "is stopping"),
    ] {
        let pair = Pair::of(Merger::merging(), attic);
        for off_for_good in [false, true] {
            let refused = pair
                .hands_over(off_for_good, &|asked| panic!("den was asked to {asked:?}"))
                .unwrap_err();
            assert!(refused.contains(why), "{why}: {refused}");
            assert!(refused.contains("den goes on as it was"), "{refused}");
        }
        assert_eq!(pair.landers(), (true, false), "{why}");
        assert!(pair.den.run().stack_lander);
    }
}

#[test]
fn killed_between_the_two_steps_and_run_again_it_ends_with_one_stack_lander() {
    for den_ends_before_the_second_try in [false, true] {
        let pair = Pair::new();
        pair.den.looks_in_a_gate.set(2);
        let told = Cell::new(false);
        let killed = pair.hands_over(false, &|asked| {
            anyhow::ensure!(!told.get(), "killed");
            told.set(asked == Asked::Stop);
            pair.den.hears(asked)
        });
        assert!(killed.unwrap_err().contains("run merge-here again"));
        assert_eq!(pair.landers(), (true, false));
        let from_was = if den_ends_before_the_second_try {
            for _ in 0..4 {
                pair.den.passes_time(BEGAN);
            }
            assert_eq!(pair.landers(), (false, false));
            FromWas::Idle
        } else {
            FromWas::Ended
        };
        assert_eq!(pair.hands_over_and_says_what_was_there(), from_was);
        assert_eq!(pair.landers(), (false, true));
        assert_eq!(
            pair.hands_over_and_says_what_was_there(),
            FromWas::Idle,
            "once more changes nothing"
        );
        assert_eq!(pair.attic.stack_landers().len(), 1);
        assert_eq!(pair.landers(), (false, true));
    }
}

#[test]
fn a_machine_that_does_not_answer_keeps_merging_unless_it_is_said_to_be_off_for_good() {
    let pair = Pair::new();
    let refused = pair.hands_over(false, &|_| unanswered()).unwrap_err();
    assert!(
        refused.contains("No route to host") && refused.contains("--off-for-good"),
        "{refused}"
    );
    assert!(!pair.attic.run().stack_lander);
    assert_eq!(pair.landers(), (true, false));

    let off = Pair::of(
        Merger::with(&["--lanes", "1"]),
        Merger::with(&["--lanes", "1"]),
    );
    let merges = off.hands_over(true, &|_| unanswered()).unwrap();
    assert_eq!(merges.from_was, FromWas::Off);
    assert_eq!(off.landers(), (false, true));

    let answers = Pair::new();
    let merges = answers
        .hands_over(true, &|asked| answers.den.hears(asked))
        .unwrap();
    assert_eq!(merges.from_was, FromWas::Ended, "one that answers is told");
}

#[test]
fn a_machine_that_falls_silent_after_it_was_told_is_asked_until_it_answers() {
    let pair = Pair::new();
    pair.den.looks_in_a_gate.set(3);
    let asked_so_far = Cell::new(0);
    let merges = pair.hands_over(true, &|asked| {
        asked_so_far.set(asked_so_far.get() + 1);
        if (4..=5).contains(&asked_so_far.get()) {
            return unanswered();
        }
        pair.den.hears(asked)
    });
    assert_eq!(merges.unwrap().from_was, FromWas::Ended);
    let said = pair.said.take();
    assert!(
        said.iter().any(|line| line.contains("den to answer again")),
        "{said:?}"
    );
}

#[test]
fn a_machine_told_again_to_merge_during_the_wait_goes_on_alone() {
    let pair = Pair::new();
    pair.den.looks_in_a_gate.set(9);
    let asked_so_far = Cell::new(0);
    let refused = pair.hands_over(false, &|asked| {
        asked_so_far.set(asked_so_far.get() + 1);
        if asked_so_far.get() == 4 {
            pair.den.up(&["--stack-lander"]);
        }
        pair.den.hears(asked)
    });
    assert!(refused.unwrap_err().contains("goes on merging there"));
    assert!(!pair.attic.run().stack_lander);
    assert_eq!(pair.landers(), (true, false));
}

#[test]
fn the_wrong_machine_named_is_refused_while_a_third_says_that_it_merges() {
    let pair = Pair::of(
        Merger::with(&["--lanes", "1"]),
        Merger::with(&["--lanes", "1"]),
    );
    let root = pair.attic.dir.path();
    let author = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    git(
        root,
        &[&author[..], &["commit", "-q", "--allow-empty", "-m", "a"]].concat(),
    );
    let runs = format!("HEAD:{}main/tip/99999999999", lane::STACK_LANDER_RUNS_REFS);
    git(root, &["push", "-q", "origin", &runs]);
    let refused = pair
        .hands_over(false, &|asked| pair.den.hears(asked))
        .unwrap_err();
    assert!(refused.contains("no stack lander runs on den"), "{refused}");
    assert!(!pair.attic.run().stack_lander);
}

#[test]
fn a_stack_lander_that_was_left_down_is_brought_back_with_only_its_seat() {
    let pair = Pair::new();
    let run = pair.attic.run().id;
    for seat in [1, STACK_LANDER_SEAT] {
        Runs::new(&mut pair.attic.store())
            .leave_down(run, seat, "it died twice", || BEGAN)
            .unwrap();
    }
    pair.hands_over_and_says_what_was_there();
    let left_down: Vec<u32> = pair.attic.run().left_down.into_keys().collect();
    assert_eq!(left_down, [1]);
}

#[test]
fn a_stack_lander_no_run_started_is_waited_for_too() {
    let pair = Pair::new();
    pair.den.hears(Asked::Stop).unwrap();
    pair.den.passes_time(BEGAN);
    pair.den.passes_time(BEGAN);
    let by_hand = RefCell::new(Some(
        lane::hold_stack_lander(&pair.den.state_dir(), "main").unwrap(),
    ));
    let asked_so_far = Cell::new(0);
    let merges = pair.hands_over(false, &|asked| {
        asked_so_far.set(asked_so_far.get() + 1);
        if asked_so_far.get() == 4 {
            by_hand.take();
        }
        assert!(!pair.attic.run().stack_lander);
        pair.den.hears(asked)
    });
    assert_eq!(merges.unwrap().from_was, FromWas::Ended);
    let said = pair.said.take();
    assert!(said[0].contains("stopped there"), "{said:?}");
}
