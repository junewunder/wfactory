use std::path::Path;

use jiff::Timestamp;
use test_services::{Call, Scripted};
use tracker::{Acting, STACK_LANDER_SEAT, StopTime};

use super::Factory;
use super::in_flight::tests::{
    holds_up_a_move, makes_the_state_impossible_to_copy, on_the_runs,
    opens_a_run_on_an_earlier_build, works_in_a_tree,
};
use super::up::tests::{Sleeps, asks_no_worker, open_run};
use crate::cli::{FactoryCli, FactoryCommand};
use crate::output::Render;
use crate::up::{InFlightLine, Upped, WaitedForQuiet, hand_back_refused};

const MODEL: &str = "TOY_MODEL";

struct World {
    dir: tempfile::TempDir,
    os: Scripted,
    acting: Acting,
}

impl World {
    fn new() -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
            os: Scripted::new(),
            acting: Acting::default(),
        }
    }

    fn with_a_run(factory: &Factory, words: &[&str]) -> World {
        let world = World::new();
        world.opens(factory, words);
        world
    }

    fn opens(&self, factory: &Factory, words: &[&str]) {
        let upped = self.upped(factory, words).unwrap();
        assert!(matches!(upped, Upped::Opened(_)), "{words:?}");
    }

    fn with_a_unit_in_the_way() -> World {
        let world = World::new();
        holds_up_a_move(world.dir.path());
        world
    }

    fn by_an_overseer(self) -> World {
        World {
            acting: Acting::new("overseer-1", "a quiet night").unwrap(),
            ..self
        }
    }

    fn upped(&self, factory: &Factory, words: &[&str]) -> anyhow::Result<Upped> {
        let cli =
            FactoryCli::read_by_the_command_built_once(["f", "up"].iter().chain(words)).unwrap();
        let FactoryCommand::Up(args) = cli.command else {
            panic!("up parses as up");
        };
        factory.up_on(
            &self.os,
            (self.dir.path(), Path::new("/bin/f")),
            &args,
            &self.acting,
            &self.dir.path().join("state"),
            &Sleeps {
                now: std::cell::Cell::new(Timestamp::UNIX_EPOCH),
                on_sleep: &|_| panic!("up waited unasked"),
            },
        )
    }

    fn refusal(&self, factory: &Factory, words: &[&str]) -> String {
        match self.upped(factory, words) {
            Err(error) => format!("{error:#}"),
            Ok(Upped::HeldUp(line)) => format!(
                "{}\n{}",
                line.human(),
                hand_back_refused(line.held_up(), WaitedForQuiet::No)
            ),
            Ok(Upped::Opened(_) | Upped::Previewed(_)) => panic!("{words:?} is not refused"),
        }
    }

    fn previewed(&self, factory: &Factory, words: &[&str]) -> InFlightLine {
        let words = [&["--dry-run"], words].concat();
        match self.upped(factory, &words).unwrap() {
            Upped::Previewed(line) => line,
            Upped::Opened(_) | Upped::HeldUp(_) => panic!("{words:?} previews nothing"),
        }
    }

    fn has_a_store(&self) -> bool {
        let state = self.dir.path().join("state");
        state.join(crate::commands::DATABASE_FILE).exists()
    }

    fn stands(&self) -> (Option<tracker::Run>, Vec<Call>) {
        let run = self.has_a_store().then(|| open_run(self.dir.path()));
        let mut calls = self.os.calls();
        calls.retain(|call| matches!(call, Call::InstallService(_) | Call::StartService { .. }));
        (run.flatten(), calls)
    }

    fn rows_of(&self, table: &str) -> i64 {
        let state = self.dir.path().join("state");
        rusqlite::Connection::open(state.join(crate::commands::DATABASE_FILE))
            .unwrap()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }
}

fn plain() -> Factory {
    asks_no_worker().program("unit", works_in_a_tree)
}

fn with_model(model: &str) -> Factory {
    plain().env(MODEL, model)
}

fn two_workers() -> Factory {
    plain().named_worker("codex", lane::Codex::new("test"))
}

fn lands_stacks() -> Factory {
    let check = lane::RunCheck {
        name: String::from("suite"),
        command: vec![String::from("run-suite")],
        time_limit: jiff::SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: lane::MustRunTests::OnATarget,
    };
    plain().stack_lander(check, "gate")
}

#[test]
fn a_dry_run_refuses_each_request_up_refuses_in_the_same_words_and_neither_changes_anything() {
    let limited = || {
        World::with_a_run(
            &plain(),
            &["--lanes", "1", "--until", "8h", "--only", "docs"],
        )
        .by_an_overseer()
    };
    let unanswered = World::new();
    unanswered.os.unreachable("No medium found");
    let lost_its_keeper = World {
        os: Scripted::new(),
        ..World::with_a_run(&plain(), &["--lanes", "1"])
    };
    let moves_a_unit = World::with_a_unit_in_the_way();
    opens_a_run_on_an_earlier_build(moves_a_unit.dir.path(), StopTime::Clear);
    let cannot_be_copied = World::with_a_run(&plain(), &["--lanes", "1"]);
    makes_the_state_impossible_to_copy(cannot_be_copied.dir.path());
    let pins_its_model = || plain().worker(lane::ClaudeCode::new("example-model-1").pin_model());
    let cases: Vec<(World, Factory, &[&str], &str)> = vec![
        (World::new(), plain(), &[], "so up needs --lanes"),
        (
            World::new(),
            plain(),
            &["--until", "8h"],
            "so up needs --lanes",
        ),
        (unanswered, plain(), &["--lanes", "1"], "No medium found"),
        (
            World::new(),
            plain(),
            &["--lanes", "1", "--stack-lander"],
            crate::stack_lander::NOT_SET_UP,
        ),
        (
            World::new(),
            plain(),
            &["--kind", "isues=1"],
            "names no kind of lane",
        ),
        (
            World::new(),
            plain(),
            &["--lanes", "1", "--only", "all", "--only", "docs"],
            "so give it alone",
        ),
        (
            World::new().by_an_overseer(),
            plain(),
            &["--lanes", "1", "--model", "two words"],
            "no model's name",
        ),
        (
            World::new(),
            plain(),
            &["--lanes", "1", "--effort", "low"],
            "--note",
        ),
        (
            World::new().by_an_overseer(),
            two_workers(),
            &["--lanes", "1", "--model", "other"],
            "default, codex",
        ),
        (
            World::new().by_an_overseer(),
            two_workers(),
            &["--lanes", "1", "--effort", "low", "--worker", "cdx"],
            "has no worker",
        ),
        (
            World::new(),
            plain(),
            &["--lanes", "1", "--keep-settings"],
            "no run is open",
        ),
        (
            lost_its_keeper,
            plain(),
            &["--keep-settings"],
            "could not read the settings",
        ),
        (
            World::with_a_run(&with_model("one"), &["--lanes", "1"]),
            plain(),
            &[],
            "--change-setting TOY_MODEL",
        ),
        (
            World::with_a_run(&with_model("one"), &["--lanes", "1"]),
            with_model("two"),
            &["--keep-settings"],
            "--keep-settings could not keep it",
        ),
        (limited(), plain(), &["--until", "none"], "later-stop"),
        (limited(), plain(), &["--only", "all"], "wider-run"),
        (
            World::with_a_unit_in_the_way(),
            plain(),
            &["--lanes", "1"],
            "is handed back at step 0",
        ),
        (
            moves_a_unit,
            plain(),
            &["--lanes", "3"],
            "2 lanes in the run",
        ),
        (cannot_be_copied, plain(), &[], crate::up::PREVIEW_FAILED),
        (
            World::new().by_an_overseer(),
            pins_its_model(),
            &["--lanes", "1", "--model", "other"],
            "pins the model of worker default to example-model-1",
        ),
        (
            World::new(),
            plain(),
            &["--lanes", "1", "--until", "99999999h"],
            "cannot place the stop time",
        ),
    ];
    for (world, factory, words, why) in cases {
        let before = world.stands();
        let refused = world.refusal(&factory, words);
        assert!(refused.contains(why), "{words:?}: {why} in {refused}");
        let dry = [words, &["--dry-run"]].concat();
        assert_eq!(world.refusal(&factory, &dry), refused, "{words:?}");
        assert_eq!(world.stands(), before, "{words:?}");
    }
}

#[test]
fn a_dry_run_with_no_run_open_says_which_run_up_would_open_and_writes_nothing() {
    let asked = [
        "--lanes",
        "2",
        "--until",
        "8h",
        "--grace",
        "5m",
        "--model",
        "example-model-2",
    ];
    let factory = plain().worker(lane::ClaudeCode::new("example-model-1"));
    let stop = crate::up::local_time(Timestamp::from_second(8 * 60 * 60).unwrap());
    let world = World::new().by_an_overseer();
    let line = world.previewed(&factory, &asked);
    let said = line.human();
    for part in [
        "no run is open, so up opens one",
        &format!("2 lanes and a lander until {stop} (grace 5m)"),
        "the default worker is claude with model example-model-2",
        "no stack lander comes with it",
        "no unit is in flight",
        "set for the run's sessions: model example-model-2 for worker default",
    ] {
        assert!(said.contains(part), "{part} in {said}");
    }
    assert!(!said.contains("moves"), "{said}");
    let shown = serde_json::to_value(&line).unwrap();
    assert_eq!(shown["opens"]["lanes"], 2, "{shown}");
    assert_eq!(shown["moves"], false, "{shown}");
    assert!(!world.has_a_store());
    assert_eq!(world.stands(), (None, Vec::new()));

    drop(crate::commands::open_store(
        &world.dir.path().join("state"),
        Timestamp::UNIX_EPOCH,
    ));
    world.previewed(&factory, &asked);
    for table in ["run", "transition", "job"] {
        assert_eq!(world.rows_of(table), 0, "{table}");
    }
    assert_eq!(world.stands(), (None, Vec::new()));

    let Upped::Opened(opened) = world.upped(&factory, &asked).unwrap() else {
        panic!("up opens the run its dry run told of");
    };
    let opened = opened.human();
    let run = "2 lanes and a lander until";
    let of_the_run = |said: &str| {
        let from = said.find(run).unwrap();
        let to = said[from..].find(')').unwrap();
        said[from..=from + to].to_owned()
    };
    assert_eq!(of_the_run(&said), of_the_run(&opened));
}

#[test]
fn a_dry_run_names_the_kinds_of_lane_and_the_stack_lander_a_first_up_would_start() {
    let lands_stacks = lands_stacks();
    let world = World::new();
    let without = world.previewed(&lands_stacks, &["--lanes", "1"]).human();
    assert!(without.contains(crate::up::NO_STACK_LANDER), "{without}");
    let kind = lands_stacks.lane_kinds()[0].name().to_owned();
    let kinds = format!("{kind}=2");
    let with = world
        .previewed(&lands_stacks, &["--kind", &kinds, "--stack-lander"])
        .human();
    assert!(
        with.contains(&format!("2 lanes (2 {kind}) and a lander"))
            && with.contains(", keeping the stack lander")
            && !with.contains("no stack lander"),
        "{with}"
    );
}

#[test]
fn a_dry_run_with_a_run_open_says_what_up_changes_before_the_units_in_flight() {
    let world = World::with_a_run(&plain(), &["--lanes", "1", "--until", "8h"]);
    let before = world.stands();
    let changing = ["--lanes", "3", "--until", "none", "--only", "docs"];
    let said = world.previewed(&plain(), &changing).human();
    let lines: Vec<&str> = said.lines().collect();
    let stop = crate::up::local_time(Timestamp::from_second(8 * 60 * 60).unwrap());
    assert_eq!(
        lines[..4],
        [
            "up changes run 1:",
            "  lanes: 1 lane in the run, 3 lanes with this up",
            &format!("  stop time: {stop} in the run, none with this up"),
            "  labels: all in the run, docs with this up",
        ],
        "{said}"
    );
    assert!(
        lines[4].starts_with("up moves the lanes onto wf build")
            && lines[4].ends_with("and no unit is in flight"),
        "{said}"
    );
    let same = world.previewed(&plain(), &[]).human();
    assert!(
        same.starts_with("run 1 keeps its lanes, stop time and the rest\n"),
        "{same}"
    );
    assert_eq!(world.stands(), before);
}

#[test]
fn a_dry_run_counts_only_the_left_down_lanes_and_landers_up_starts_again() {
    let factory = lands_stacks();
    let world = World::with_a_run(&factory, &["--lanes", "3", "--stack-lander"]);
    let run = open_run(world.dir.path()).unwrap().id;
    on_the_runs(world.dir.path(), |runs| {
        for seat in [1, 3, STACK_LANDER_SEAT] {
            runs.leave_down(run, seat, "died twice", || Timestamp::UNIX_EPOCH)
                .unwrap();
        }
    });
    let started_again = |words: &[&str]| {
        let said = world.previewed(&factory, words).human();
        let line = said.lines().find(|line| line.contains("left down"));
        line.map(str::to_owned)
    };
    let all_three = "3 lanes and landers that were left down start again";
    let two = "2 lanes and landers that were left down start again";
    let one = "1 lane or lander that was left down starts again";
    let drops_both = ["--lanes", "2", "--stack-lander=false"];
    for (words, says) in [
        (&[][..], all_three),
        (&["--lanes", "2"], two),
        (&["--stack-lander=false"], two),
        (&drops_both, one),
    ] {
        assert_eq!(started_again(words).as_deref(), Some(says), "{words:?}");
    }
    world.upped(&factory, &drops_both).unwrap();
    assert_eq!(started_again(&[]), None);
}

#[test]
fn a_dry_run_leaves_500_kib_of_a_test_threads_stack_free() {
    const DEFAULT: usize = 2048 * 1024;
    const TO_SPARE: usize = 500 * 1024;
    let deepest =
        "a_dry_run_refuses_each_request_up_refuses_in_the_same_words_and_neither_changes_anything";
    let (_, module) = module_path!().split_once("::").unwrap();
    let ran = std::process::Command::new(os::executable().unwrap())
        .args([&format!("{module}::{deepest}"), "--exact"])
        .env("RUST_MIN_STACK", (DEFAULT - TO_SPARE).to_string())
        .output()
        .unwrap();
    let said = [ran.stdout, ran.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(
        ran.status.success() && said.contains("1 passed"),
        "{deepest} needs more than {} KiB of stack. If it overflowed, clap's derive makes one frame of all the arguments written inline in a subcommand enum: move those of the largest enum, such as FactoryCommand, into clap::Args structs.\n{said}",
        (DEFAULT - TO_SPARE) / 1024
    );
}
