use std::path::Path;

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use lane::{Cx, Outcome, Stop};
use test_services::{Call, Scripted};
use tracker::{Runs, Tracker, Unit};

use super::Factory;
use super::up::tests::Sleeps;
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::open_store;
use crate::output::Render;
use crate::up::Upped;

const MODEL: &str = "TOY_MODEL";
const STARTS_AGAIN: &str = "the keeper starts each lane and lander again with it";

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn makes_a_tree(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    cx.workspace()?;
    Ok(Outcome::Finished {
        note: String::from("made"),
    })
}

fn plain() -> Factory {
    Factory::new("toy")
        .env("PATH", "/no-worker-here")
        .program("unit", makes_a_tree)
}

fn with_model(model: &str) -> Factory {
    plain().env(MODEL, model)
}

enum Said {
    Opened(String),
    Previewed(String),
    HeldUp(String),
    Refused(String),
}

struct World {
    dir: tempfile::TempDir,
    os: Scripted,
}

impl World {
    fn with_a_run_on_this_build() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            os: Scripted::new(),
        };
        let opened = world.up(&with_model("one"), &["--lanes", "1"]);
        assert!(matches!(opened, Said::Opened(_)));
        let mut store = world.store();
        let mut runs = Runs::new(&mut store);
        let run = runs.open_run().unwrap().unwrap();
        let build = os::Build::running().unwrap();
        let run = runs.move_to_build(&run, &build, now).unwrap();
        runs.pass_on(&run, &world.environment_of_the_keeper(), now)
            .unwrap();
        runs.leave_down(run.id, 1, "died twice", now).unwrap();
        world
    }

    fn store(&self) -> store::Store {
        open_store(&self.dir.path().join("state"), now()).unwrap()
    }

    fn environment_of_the_keeper(&self) -> String {
        let keeper = crate::up::keeper_name(&self.store()).unwrap();
        let service = os::Os::service_env(&self.os, &keeper).unwrap().unwrap();
        crate::up::environment_the_keeper_started_with(|name| service.get(name).cloned()).unwrap()
    }

    fn keeper_takes_the_environment(&self) {
        let environment = self.environment_of_the_keeper();
        let run = self.run();
        Runs::new(&mut self.store())
            .pass_on(&run, &environment, now)
            .unwrap();
    }

    fn run(&self) -> tracker::Run {
        Runs::new(&mut self.store()).open_run().unwrap().unwrap()
    }

    fn claims_a_unit_whose_first_step_was(&self, kind: &str) {
        let mut store = self.store();
        let mut tracker = Tracker::new(&mut store);
        tracker.add("say hello", "", "unit", now()).unwrap();
        let ttl = SignedDuration::from_mins(5);
        let claim = tracker.claim("lane-1", ttl, now()).unwrap().unwrap();
        store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build)
                 VALUES (?1, ?2, 0, ?3, '{}', ?4, ?5)",
                rusqlite::params![
                    claim.unit.id.0,
                    claim.attempt,
                    kind,
                    now().as_millisecond(),
                    os::Build::running().unwrap().hex()
                ],
            )
            .unwrap();
    }

    fn finishes_the_unit(&self, now: Timestamp) {
        Tracker::new(&mut self.store())
            .finish(tracker::UnitId(1), 1, "", now)
            .unwrap();
    }

    fn can_no_longer_be_copied(&self) {
        let store = self.store();
        let sql = store.sql().unwrap();
        sql.execute_batch(
            "CREATE TABLE spare (id INTEGER PRIMARY KEY);
             PRAGMA writable_schema = ON;
             UPDATE sqlite_schema SET rootpage =
               (SELECT rootpage FROM sqlite_schema WHERE name = 'run_one_open')
             WHERE name = 'spare';
             PRAGMA writable_schema = OFF;",
        )
        .unwrap();
    }

    fn up(&self, factory: &Factory, words: &[&str]) -> Said {
        self.up_sleeping(factory, words, &|_| panic!("up waited unasked"))
    }

    fn upped(
        &self,
        factory: &Factory,
        words: &[&str],
        on_sleep: &dyn Fn(Timestamp),
    ) -> anyhow::Result<Upped> {
        let cli = FactoryCli::try_parse_from(["toy", "up"].iter().chain(words)).unwrap();
        let FactoryCommand::Up(args) = cli.command else {
            panic!("up parses as up");
        };
        factory.up_on(
            &self.os,
            (self.dir.path(), Path::new("/bin/toy")),
            &args,
            &tracker::Acting::default(),
            &self.dir.path().join("state"),
            &Sleeps {
                now: std::cell::Cell::new(now()),
                on_sleep,
            },
        )
    }

    fn up_sleeping(&self, factory: &Factory, words: &[&str], on_sleep: &dyn Fn(Timestamp)) -> Said {
        match self.upped(factory, words, on_sleep) {
            Ok(Upped::Opened(line)) => Said::Opened(line.human()),
            Ok(Upped::Previewed(line)) => Said::Previewed(line.human()),
            Ok(Upped::HeldUp(line)) => Said::HeldUp(line.human()),
            Err(error) => Said::Refused(format!("{error:#}")),
        }
    }

    fn service_calls(&self) -> Vec<Call> {
        self.os
            .calls()
            .into_iter()
            .filter(|call| matches!(call, Call::InstallService(_) | Call::StartService { .. }))
            .collect()
    }

    fn unchanged_by(&self, up: impl FnOnce() -> Said) -> Said {
        let before = (self.run(), self.service_calls());
        let said = up();
        assert_eq!((self.run(), self.service_calls()), before);
        said
    }

    fn last_restarted(&self) -> bool {
        match self.service_calls().last() {
            Some(Call::StartService { restart, .. }) => *restart,
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn up_without_a_setting_the_open_run_has_changes_nothing_and_names_it_and_with_it_brings_a_lane_back()
 {
    let world = World::with_a_run_on_this_build();
    for (factory, now) in [(plain(), "unset now"), (with_model("two"), "\"two\" now")] {
        let said = world.unchanged_by(|| world.up(&factory, &["--hand-back"]));
        let Said::Refused(why) = said else {
            panic!("up changed a setting nobody named");
        };
        for part in [
            &format!("TOY_MODEL: \"one\" in the run, {now}"),
            "env TOY_MODEL=one toy up",
            "--change-setting TOY_MODEL",
        ] {
            assert!(why.contains(part), "{part} in {why}");
        }
        assert!(
            why.find("add: --keep-settings") < why.find("env TOY_MODEL=one toy up")
                && why.contains("add: --keep-settings"),
            "{why}"
        );
    }
    assert!(world.run().left_down.contains_key(&1));
    assert!(matches!(world.up(&with_model("one"), &[]), Said::Opened(_)));
    assert!(world.run().left_down.is_empty());
    assert!(!world.last_restarted());
}

#[test]
fn a_setting_named_to_change_goes_and_the_next_up_without_it_is_no_change() {
    let world = World::with_a_run_on_this_build();
    let other = ["--change-setting", "TOY_OTHER"];
    assert!(matches!(
        world.unchanged_by(|| world.up(&plain(), &other)),
        Said::Refused(_)
    ));
    let Said::Opened(said) = world.up(&plain(), &["--change-setting", MODEL]) else {
        panic!("a change named goes through");
    };
    assert!(
        said.contains("TOY_MODEL: \"one\" in the run, unset now"),
        "{said}"
    );
    assert!(
        said.contains(STARTS_AGAIN) && said.contains("sessions keep running"),
        "{said}"
    );
    assert!(world.last_restarted());
    assert!(matches!(world.up(&plain(), &[]), Said::Opened(_)));
    assert!(
        world.last_restarted(),
        "until a keeper took the change, up restarts it, for the up before may have died first"
    );
    world.keeper_takes_the_environment();
    let Said::Opened(said) = world.up(&plain(), &[]) else {
        panic!("nothing changes");
    };
    assert!(!said.contains(STARTS_AGAIN), "{said}");
    assert!(!world.last_restarted());
}

#[test]
fn a_changed_path_starts_the_lanes_again_without_being_named_and_up_and_its_preview_say_so() {
    let world = World::with_a_run_on_this_build();
    let elsewhere = with_model("one").env("PATH", "/no-worker-there");
    let same = world.unchanged_by(|| world.up(&with_model("one"), &["--dry-run"]));
    let Said::Previewed(same) = same else {
        panic!("a dry run previews");
    };
    assert!(
        same.contains("so up moves no lane and every unit") && !same.contains("PATH"),
        "{same}"
    );
    let previewed = world.unchanged_by(|| world.up(&elsewhere, &["--dry-run"]));
    let Said::Previewed(previewed) = previewed else {
        panic!("a dry run previews");
    };
    let Said::Opened(opened) = world.up(&elsewhere, &[]) else {
        panic!("a changed PATH needs no --change-setting");
    };
    for said in [previewed, opened] {
        for part in [
            STARTS_AGAIN,
            "essions keep running",
            "this up changes the PATH the run passes on",
        ] {
            assert!(said.contains(part), "{part} in {said}");
        }
        assert!(!said.contains("--change-setting PATH"), "{said}");
    }
    assert!(world.last_restarted());
}

#[test]
fn a_change_that_diverges_a_unit_on_the_same_build_is_held_up_until_told_to_hand_back() {
    let world = World::with_a_run_on_this_build();
    world.claims_a_unit_whose_first_step_was("writer");
    let named = ["--change-setting", MODEL];
    let added = with_model("one").env("TOY_NEW", "x");
    for (factory, words) in [(plain(), &named[..]), (added, &[])] {
        let Said::HeldUp(said) = world.unchanged_by(|| world.up(&factory, words)) else {
            panic!("a unit that diverges holds up the change");
        };
        assert!(said.contains("diverges at step 0"), "{said}");
    }
    assert!(matches!(
        world.up(&plain(), &["--change-setting", MODEL, "--hand-back"]),
        Said::Opened(_)
    ));
}

#[test]
fn a_dry_run_is_held_up_by_a_unit_that_diverges_only_where_up_is() {
    let world = World::with_a_run_on_this_build();
    world.claims_a_unit_whose_first_step_was("writer");
    let added = with_model("one").env("TOY_NEW", "x");
    let dry_run = |factory: &Factory| world.unchanged_by(|| world.up(factory, &["--dry-run"]));
    let Said::HeldUp(foreseen) = dry_run(&added) else {
        panic!("a dry run is held up where up is");
    };
    let Said::HeldUp(said) = world.up(&added, &[]) else {
        panic!("a unit that diverges holds up the change");
    };
    assert_eq!(foreseen, said);
    assert!(matches!(dry_run(&with_model("one")), Said::Previewed(_)));
    assert!(matches!(world.up(&with_model("one"), &[]), Said::Opened(_)));
}

#[test]
fn up_when_quiet_waits_for_a_unit_a_changed_setting_would_make_diverge() {
    let world = World::with_a_run_on_this_build();
    world.claims_a_unit_whose_first_step_was("writer");
    let added = with_model("one").env("TOY_NEW", "x");
    let sleeps = std::cell::Cell::new(0);
    let said = world.up_sleeping(&added, &["--when-quiet", "2h"], &|now| {
        sleeps.set(sleeps.get() + 1);
        if sleeps.get() == 2 {
            world.finishes_the_unit(now);
        }
    });
    let Said::Opened(said) = said else {
        panic!("the change goes through once the unit is out of the way");
    };
    assert!(said.contains("TOY_NEW: unset in the run"), "{said}");
    assert_eq!(sleeps.get(), 2);
}

#[test]
fn up_when_quiet_refuses_to_take_back_a_setting_another_up_changed_while_it_waited() {
    let world = World::with_a_run_on_this_build();
    world.claims_a_unit_whose_first_step_was("writer");
    let added = with_model("one").env("TOY_NEW", "x");
    let said = world.up_sleeping(&added, &["--when-quiet", "2h"], &|now| {
        let named = ["--change-setting", MODEL, "--hand-back"];
        assert!(matches!(
            world.up(&with_model("two"), &named),
            Said::Opened(_)
        ));
        world.finishes_the_unit(now);
    });
    let Said::Refused(why) = said else {
        panic!("up took back a setting nobody named");
    };
    assert!(
        why.contains("TOY_MODEL: \"two\" in the run, \"one\" now"),
        "{why}"
    );
}

#[test]
fn up_when_quiet_refuses_a_setting_nobody_named_before_it_waits() {
    let world = World::with_a_run_on_this_build();
    world.claims_a_unit_whose_first_step_was("writer");
    let said = world.unchanged_by(|| world.up(&plain(), &["--when-quiet", "2h"]));
    let Said::Refused(why) = said else {
        panic!("up changed a setting nobody named");
    };
    assert!(why.contains("--change-setting TOY_MODEL"), "{why}");
}

#[test]
fn a_dry_run_lists_the_settings_that_were_named_to_change() {
    let world = World::with_a_run_on_this_build();
    let preview = |factory: &Factory, words: &[&str]| {
        let words = [&["--dry-run"], words].concat();
        match world.unchanged_by(|| world.up(factory, &words)) {
            Said::Previewed(said) => said,
            _ => panic!("a dry run previews"),
        }
    };
    let gone = "TOY_MODEL: \"one\" in the run, unset now";
    let named = preview(&plain(), &["--change-setting", MODEL]);
    assert!(named.contains(gone), "{named}");
    let same = preview(&with_model("one"), &[]);
    assert!(!same.contains(MODEL), "{same}");
}

#[test]
fn path_and_home_are_no_settings_and_a_secret_is_named_without_its_value() {
    let env = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    };
    let changes = crate::up::setting_changes(
        &env(&[("PATH", "/a"), ("HOME", "/b"), ("GH_TOKEN", "made-up-1")]),
        &env(&[("PATH", "/c"), ("GH_TOKEN", "made-up-2")]),
    );
    let names: Vec<&str> = changes.iter().map(|change| change.name.as_str()).collect();
    assert_eq!(names, ["GH_TOKEN"]);
    let keeper = os::JobName::new("wf-keeper-1").unwrap();
    let how = |changes: &[_]| crate::up::how_to_settle("toy", &keeper, changes);
    let refused = crate::up::settings_refused(&changes, &how(&changes));
    for absent in ["made-up", "GH_TOKEN=", "env "] {
        assert!(!refused.contains(absent), "{absent} in {refused}");
    }
    for part in [
        "Or set GH_TOKEN before toy up, to the value the run was started with",
        "systemctl --user cat wf-keeper-1.service",
        "--change-setting GH_TOKEN",
    ] {
        assert!(refused.contains(part), "{part} in {refused}");
    }

    let both = how(&crate::up::setting_changes(
        &env(&[("GH_TOKEN", "made-up-1"), (MODEL, "one")]),
        &env(&[]),
    ));
    for part in [
        "as in: env TOY_MODEL=one toy up\n",
        "That command leaves out GH_TOKEN: set that too",
    ] {
        assert!(both.contains(part), "{part} in {both}");
    }
    assert!(!both.contains("GH_TOKEN="), "{both}");
}

#[test]
fn a_state_that_cannot_be_copied_still_guards_the_settings_and_hand_back_goes_on_without_the_preview()
 {
    let world = World::with_a_run_on_this_build();
    world.can_no_longer_be_copied();
    let refused =
        |factory: &Factory, words: &[&str]| match world.unchanged_by(|| world.up(factory, words)) {
            Said::Refused(why) => why,
            _ => panic!("up went on"),
        };
    let unsettled = refused(&plain(), &["--hand-back"]);
    assert!(
        unsettled.contains("env TOY_MODEL=one toy up"),
        "{unsettled}"
    );
    for words in [&[][..], &["--when-quiet", "8h"]] {
        let unknown = refused(&with_model("one"), words);
        assert!(unknown.contains(crate::up::PREVIEW_FAILED), "{unknown}");
        assert!(
            unknown.contains("cannot read a copy of the state"),
            "{unknown}"
        );
    }
    let Said::Opened(said) = world.up(&plain(), &["--change-setting", MODEL, "--hand-back"]) else {
        panic!("--hand-back goes on without knowing");
    };
    assert!(
        said.contains("TOY_MODEL: \"one\" in the run, unset now"),
        "{said}"
    );
}

#[test]
fn a_store_from_before_runs_were_kept_has_no_open_run_and_an_older_open_run_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let id = uuid::Uuid::from_u128(7);
    let keeper = |last: &str, sql: &str| {
        let state = dir.path().join(last);
        std::fs::create_dir(&state).unwrap();
        let path = state.join(crate::commands::DATABASE_FILE);
        store::create_as_of(&path, id, last).unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        crate::up::open_runs_keeper(&state).unwrap()
    };
    assert_eq!(keeper("schedule", ""), None);
    let found = keeper(
        "runs",
        "INSERT INTO run (started_at, upped_at, lanes, grace_ms) VALUES (1, 1, 1, 0)",
    );
    let current = store::Store::open(&dir.path().join("current.db"), id).unwrap();
    assert_eq!(found, Some(crate::up::keeper_name(&current).unwrap()));
}

type Variables = std::collections::BTreeMap<String, String>;

fn variables(pairs: &[(&str, &str)]) -> Variables {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

fn starts_again_with(
    (by_the_run, by_this_up, in_this_shell): (&Variables, &Variables, &Variables),
    named: &[&str],
    ignored_before: Option<&[crate::up::SettingChange]>,
) -> Option<crate::up::KeptSettings> {
    let named: Vec<String> = named.iter().map(|name| (*name).to_owned()).collect();
    let passed = crate::up::Passed {
        by_the_run,
        by_this_up,
        in_this_shell,
    };
    crate::up::KeptSettings::to_start_again_with(&passed, &named, ignored_before)
}

#[test]
fn a_variable_another_one_hid_is_taken_out_too_and_up_starts_again_once_for_it() {
    let run = variables(&[(MODEL, "one")]);
    let hiding = variables(&[("TOY_FIRST", "f")]);
    let both = variables(&[("TOY_FIRST", "f"), ("TOY_SECOND", "s"), (MODEL, "two")]);
    let first = starts_again_with((&run, &hiding, &both), &[], None).unwrap();
    assert_eq!(first.not_in_the_run, ["TOY_FIRST"]);
    let ignored = |kept: &crate::up::KeptSettings| -> Vec<(String, Option<String>)> {
        let ignored = kept.ignored.iter();
        ignored
            .map(|one| (one.name.clone(), one.now.clone()))
            .collect()
    };
    let held = |name: &str, value: &str| (name.to_owned(), Some(value.to_owned()));
    assert_eq!(
        ignored(&first),
        [held("TOY_FIRST", "f"), held(MODEL, "two")],
        "a value of this shell that the factory did not read is ignored too"
    );

    let shown = variables(&[("TOY_SECOND", "s"), (MODEL, "one")]);
    let again = |named: &[&str], before: &crate::up::KeptSettings| {
        starts_again_with((&run, &shown, &shown), named, Some(&before.ignored))
    };
    assert_eq!(again(&["TOY_SECOND"], &first), None, "it was asked for");
    let second = again(&[], &first).unwrap();
    assert_eq!(second.not_in_the_run, ["TOY_SECOND"]);
    assert_eq!(
        ignored(&second),
        [
            held("TOY_FIRST", "f"),
            held(MODEL, "two"),
            held("TOY_SECOND", "s")
        ]
    );
    assert_eq!(
        again(&[], &second),
        None,
        "what the factory's code puts back does not start up again for ever"
    );
}

#[test]
fn a_setting_the_factorys_code_adds_to_the_run_is_told_as_changed_and_not_as_ignored() {
    let world = World::with_a_run_on_this_build();
    let adds = with_model("one").env("TOY_NEW", "x");
    let run = variables(&[(MODEL, "one")]);
    let coded = variables(&[(MODEL, "one"), ("TOY_NEW", "x")]);
    let from_elsewhere = starts_again_with((&run, &coded, &run), &[], None).unwrap();
    assert_eq!(from_elsewhere.ignored, [], "this shell held no TOY_NEW");

    let shell = variables(&[(MODEL, "two"), ("TOY_NEW", "y")]);
    let passed = variables(&[(MODEL, "two"), ("TOY_NEW", "x")]);
    let kept = starts_again_with((&run, &passed, &shell), &[], None).unwrap();
    assert_eq!(kept.ignored.len(), 2);
    assert_eq!(
        starts_again_with((&run, &coded, &run), &[], Some(&kept.ignored)),
        None
    );
    for words in [&["--keep-settings", "--dry-run"][..], &["--keep-settings"]] {
        let upped = world.upped(&adds, words, &|_| panic!("up waited unasked"));
        let said = match upped.unwrap().having_ignored(kept.ignored.clone()) {
            Upped::Opened(line) => line.human(),
            Upped::Previewed(line) | Upped::HeldUp(line) => line.human(),
        };
        assert!(
            said.contains("TOY_NEW: unset in the run, \"x\" now")
                && said.contains("TOY_MODEL: \"one\" in the run, \"two\" in this shell")
                && !said.contains("\"y\" in this shell")
                && !said.contains("\"x\" in this shell"),
            "{said}"
        );
    }
}

#[test]
fn kept_settings_are_all_the_runs_but_the_named_and_what_this_shell_held_is_ignored_with_secrets_hidden()
 {
    let run = variables(&[
        ("PATH", "/run"),
        ("GH_TOKEN", "made-up-1"),
        (MODEL, "one"),
        ("TOY_MISSING", "m"),
        ("TOY_SAME", "s"),
    ]);
    let shell = variables(&[
        ("PATH", "/shell"),
        ("GH_TOKEN", "made-up-2"),
        (MODEL, "two"),
        ("TOY_NEW", "n"),
        ("TOY_SAME", "s"),
    ]);
    let keep = |now: &Variables, named: &[&str]| starts_again_with((&run, now, now), named, None);
    let kept = keep(&shell, &[MODEL]).unwrap();
    assert_eq!(
        kept.from_the_run,
        variables(&[
            ("GH_TOKEN", "made-up-1"),
            ("TOY_MISSING", "m"),
            ("TOY_SAME", "s"),
        ])
    );
    assert_eq!(kept.not_in_the_run, ["TOY_NEW"]);
    let ignored: Vec<&str> = kept.ignored.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(ignored, ["GH_TOKEN", "TOY_NEW"]);
    assert!(!format!("{:?}", kept.ignored).contains("made-up"));
    let mut same = run.clone();
    same.insert(String::from("PATH"), String::from("/shell"));
    assert_eq!(keep(&same, &[]), None);
    same.insert(MODEL.to_owned(), String::from("two"));
    assert_eq!(keep(&same, &[MODEL]), None, "nothing is left to keep");
}

#[test]
fn up_keeping_settings_refuses_what_the_factorys_code_sets_otherwise_and_does_not_offer_the_same_again()
 {
    let world = World::with_a_run_on_this_build();
    let two = with_model("two");
    let Said::Refused(why) = world.unchanged_by(|| world.up(&two, &["--keep-settings"])) else {
        panic!("up changed a setting it was told to keep");
    };
    assert!(
        why.contains("the factory's own code sets it otherwise")
            && why.contains("add: --change-setting TOY_MODEL")
            && !why.contains("add: --keep-settings"),
        "{why}"
    );
}

#[test]
fn up_keeping_settings_with_no_open_run_or_no_keeper_to_read_changes_nothing_and_opens_no_run() {
    let keeping = ["--keep-settings", "--lanes", "2"];
    let mut world = World {
        dir: tempfile::tempdir().unwrap(),
        os: Scripted::new(),
    };
    let Said::Refused(why) = world.up(&plain(), &keeping) else {
        panic!("there was no run to keep settings of");
    };
    assert!(why.contains("no run is open"), "{why}");
    assert_eq!(
        Runs::new(&mut world.store()).open_run().unwrap(),
        None,
        "a refused up opens no run"
    );

    world = World::with_a_run_on_this_build();
    world.os = Scripted::new();
    for factory in [plain(), with_model("one")] {
        let Said::Refused(why) = world.unchanged_by(|| world.up(&factory, &keeping)) else {
            panic!("up went on without the settings it was told to keep");
        };
        assert!(
            why.contains("could not read the settings the open run has")
                && why.contains("wf-keeper-"),
            "{why}"
        );
    }
}
