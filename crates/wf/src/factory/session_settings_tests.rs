use std::path::Path;
use std::sync::{Arc, Mutex};

use clap::Parser;
use jiff::Timestamp;
use lane::{ClaudeCode, Codex};
use test_services::Scripted;
use tracker::{Acting, Runs, Setting, SettingPlace, Tracker, UnitId, Up};

use super::Factory;
use super::up::tests::{open_run, up_acting, up_of};
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::open_store;
use crate::output::{Output, Render};
use crate::up::SettingsListed;

fn one_lane() -> Up {
    Up {
        lanes: Some(1),
        ..Up::default()
    }
}

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn one_worker() -> Factory {
    Factory::new("f")
        .env("PATH", "/no-worker-here")
        .program("issue", |_, _| panic!("no unit is worked"))
}

fn two_workers() -> Factory {
    one_worker().named_worker("codex", Codex::new("test"))
}

fn default_pinned() -> Factory {
    two_workers().worker(ClaudeCode::new("example-model-1").pin_model())
}

fn state_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open_store(dir.path(), now()).unwrap();
    Runs::new(&mut store).up(&one_lane(), now()).unwrap();
    Tracker::new(&mut store)
        .add("say hello", "", "issue", now())
        .unwrap();
    dir
}

fn settings(factory: &Factory, state_dir: &Path, words: &[&str]) -> Result<(), String> {
    let cli = FactoryCli::read_by_the_command_built_once(["f", "settings"].iter().chain(words))
        .map_err(|refused| refused.to_string())?;
    let acting = cli.acting().map_err(|refused| refused.to_string())?;
    let FactoryCommand::Settings(command) = &cli.command else {
        panic!("{words:?} is no settings command");
    };
    factory
        .session_settings(command, &acting, state_dir, &now, Output::of(true))
        .map(|_| ())
        .map_err(|refused| format!("{refused:#}"))
}

fn listed(state_dir: &Path) -> Vec<Setting> {
    let mut store = open_store(state_dir, now()).unwrap();
    Runs::new(&mut store).settings().unwrap()
}

#[test]
fn a_model_for_no_named_worker_is_refused_with_the_list_of_two_and_taken_by_an_only_one() {
    let dir = state_dir();
    let set = ["set", "--model", "opus", "--effort", "low", "--note", "try"];
    let refused = settings(&two_workers(), dir.path(), &set).unwrap_err();
    assert!(refused.contains("--worker"), "{refused}");
    assert!(refused.contains("default, codex"), "{refused}");
    assert_eq!(listed(dir.path()), []);

    settings(&one_worker(), dir.path(), &set).unwrap();
    let shown: Vec<_> = listed(dir.path())
        .into_iter()
        .map(|setting| (setting.worker, setting.value.shown()))
        .collect();
    assert_eq!(
        shown,
        [
            (None, String::from("low")),
            (Some(String::from("default")), String::from("opus")),
        ]
    );
}

#[test]
fn a_change_that_would_reach_no_session_is_refused_and_says_what_there_is() {
    let dir = state_dir();
    let factory = two_workers();
    for (words, says) in [
        (&["set", "--effort", "hihg", "--note", "x"][..], "xhigh"),
        (&["set", "--note", "x"], "--model"),
        (&["set", "--effort", "low"], "--note"),
        (
            &["set", "--model", "o", "--worker", "cdx", "--note", "x"],
            "default, codex",
        ),
        (
            &["set", "--effort", "low", "--kind", "isue", "--note", "x"],
            "its kinds are issue",
        ),
        (
            &["set", "--effort", "low", "--unit", "9", "--note", "x"],
            "9",
        ),
        (
            &["set", "--model", "", "--worker", "codex", "--note", "x"],
            "model",
        ),
        (&["clear", "--note", "x"], "nothing"),
    ] {
        let refused = settings(&factory, dir.path(), words).unwrap_err();
        assert!(refused.contains(says), "{words:?}: {refused}");
        assert_eq!(listed(dir.path()), [], "{words:?}");
    }
}

#[test]
fn the_list_names_each_place_who_set_it_and_why_with_the_narrowest_first() {
    let dir = state_dir();
    let factory = two_workers();
    for words in [
        &["set", "--effort", "low", "--note", "a cheap night"][..],
        &["set", "--kind", "issue", "--effort", "high", "--note", "k"],
        &[
            "set",
            "--unit",
            "1",
            "--model",
            "opus",
            "--worker",
            "codex",
            "--by",
            "overseer-2",
            "--note",
            "a hard one",
        ],
    ] {
        settings(&factory, dir.path(), words).unwrap();
    }
    let set = listed(dir.path());
    assert_eq!(set[0].place, SettingPlace::Unit(UnitId(1)));
    let table = SettingsListed {
        settings: factory.settings_shown(set),
    }
    .human();
    let lines: Vec<&str> = table.lines().skip(1).collect();
    for (line, says) in lines.iter().zip([
        &["unit 1", "codex", "opus", "overseer-2", "a hard one"][..],
        &["kind issue", "any", "effort", "high", "owner"],
        &["run 1", "low", "a cheap night"],
    ]) {
        for word in says {
            assert!(line.contains(word), "{word}: {table}");
        }
    }
    settings(
        &factory,
        dir.path(),
        &["clear", "--effort", "--note", "day"],
    )
    .unwrap();
    assert_eq!(listed(dir.path()).len(), 2);
}

const PLACES: [&[&str]; 3] = [&[], &["--kind", "issue"], &["--unit", "1"]];

fn set_at(place: &[&'static str], values: &[&'static str]) -> Vec<&'static str> {
    [&["set", "--note", "x"], place, values].concat()
}

#[test]
fn a_pinned_model_is_refused_at_each_place_and_its_effort_and_another_workers_model_are_not() {
    let dir = state_dir();
    let factory = default_pinned();
    for place in PLACES {
        let model = set_at(place, &["--model", "other", "--worker", "default"]);
        let refused = settings(&factory, dir.path(), &model).unwrap_err();
        for says in ["default", "example-model-1", "pull request", "--effort"] {
            assert!(refused.contains(says), "{says}: {refused}");
        }
        assert_eq!(listed(dir.path()), [], "{place:?}");
        for allowed in [
            &["--effort", "low", "--worker", "default"],
            &["--model", "other", "--worker", "codex"],
        ] {
            settings(&factory, dir.path(), &set_at(place, allowed)).unwrap();
        }
        let clear = [&["clear", "--note", "x"], place].concat();
        settings(&factory, dir.path(), &clear).unwrap();
    }
}

#[test]
fn a_model_with_no_worker_named_is_refused_with_only_the_workers_that_can_take_it() {
    let dir = state_dir();
    let all_pinned = one_worker()
        .worker(ClaudeCode::new("example-model-1").pin_model())
        .named_worker("codex", Codex::new("example-model-2").pin_model());
    let set = set_at(&[], &["--model", "other"]);
    let refused = settings(&default_pinned(), dir.path(), &set).unwrap_err();
    assert!(refused.contains("one of codex. "), "{refused}");
    assert!(refused.contains("pinned to example-model-1"), "{refused}");
    let refused = settings(&all_pinned, dir.path(), &set).unwrap_err();
    assert!(!refused.contains("--worker"), "{refused}");
    assert!(
        refused.contains("example-model-1, example-model-2"),
        "{refused}"
    );
}

#[test]
fn a_model_set_before_the_pin_is_listed_with_why_it_no_longer_applies_and_can_be_cleared() {
    let dir = state_dir();
    let set = set_at(
        &[],
        &["--model", "other", "--effort", "low", "--worker", "default"],
    );
    settings(&two_workers(), dir.path(), &set).unwrap();
    let list = |factory: &Factory| SettingsListed {
        settings: factory.settings_shown(listed(dir.path())),
    };
    let before = list(&two_workers()).human();
    assert!(!before.contains("no longer applies"), "{before}");

    let after = list(&default_pinned());
    let shown = after.human();
    let whys: Vec<&str> = shown
        .lines()
        .filter(|line| line.contains("no longer applies"))
        .collect();
    assert_eq!(whys.len(), 1, "{shown}");
    for says in ["model other", "run 1", "example-model-1", "pull request"] {
        assert!(whys[0].contains(says), "{says}: {shown}");
    }
    let json = serde_json::to_value(&after).unwrap();
    let told = json["settings"].as_array().unwrap().iter();
    let told: Vec<_> = told
        .map(|row| {
            (
                row["setting"].as_str(),
                row["no_longer_applies"].is_string(),
            )
        })
        .collect();
    assert!(told.contains(&(Some("model"), true)), "{json}");
    assert!(told.contains(&(Some("effort"), false)), "{json}");

    let clear = ["clear", "--model", "--note", "x"];
    settings(&default_pinned(), dir.path(), &clear).unwrap();
    assert_eq!(listed(dir.path()).len(), 1);
}

#[test]
fn a_pause_level_is_set_for_the_open_run_and_listed_with_its_provider() {
    let dir = state_dir();
    let factory = two_workers();
    for words in [
        &["set", "--pause-below", "30", "--note", "my afternoon"][..],
        &[
            "set",
            "--pause-below",
            "0",
            "--provider",
            "codex",
            "--note",
            "x",
        ],
    ] {
        settings(&factory, dir.path(), words).unwrap();
    }
    let table = SettingsListed {
        settings: factory.settings_shown(listed(dir.path())),
    }
    .human();
    assert!(table.contains("pause_below of codex"), "{table}");
    assert!(table.contains("30%"), "{table}");
    let store = open_store(dir.path(), now()).unwrap();
    let levels: Vec<(lane::Plan, u32)> = factory
        .plans_with_levels(&store)
        .unwrap()
        .into_iter()
        .map(|with_level| (with_level.plan, with_level.level.percent))
        .collect();
    assert_eq!(levels, [(lane::Plan::Claude, 30), (lane::Plan::Codex, 0)]);
}

#[test]
fn a_pause_level_is_set_and_taken_back_at_each_place() {
    let dir = state_dir();
    let factory = one_worker();
    for place in PLACES {
        settings(
            &factory,
            dir.path(),
            &set_at(place, &["--pause-below", "0"]),
        )
        .unwrap();
        let shown: Vec<_> = listed(dir.path())
            .iter()
            .map(|setting| setting.value.shown())
            .collect();
        assert_eq!(shown, ["0%"], "{place:?}");
        let clear = [&["clear", "--pause-below", "--note", "x"], place].concat();
        settings(&factory, dir.path(), &clear).unwrap();
        assert_eq!(listed(dir.path()), [], "{place:?}");
    }
}

#[test]
fn a_pause_level_that_would_pause_nothing_is_refused() {
    let dir = state_dir();
    for (words, says) in [
        (&["--pause-below", "101"][..], "0..=100"),
        (&["--pause-below", "30", "--worker", "default"], "--worker"),
        (
            &["--effort", "low", "--provider", "claude"],
            "--pause-below",
        ),
        (
            &["--pause-below", "30", "--provider", "codex"],
            "its providers are claude",
        ),
    ] {
        let words = set_at(&[], words);
        let refused = settings(&one_worker(), dir.path(), &words).unwrap_err();
        assert!(refused.contains(says), "{words:?}: {refused}");
        assert_eq!(listed(dir.path()), [], "{words:?}");
    }
}

#[test]
fn a_worker_is_set_at_each_place_and_one_the_factory_did_not_register_is_refused_with_the_list() {
    let dir = state_dir();
    let factory = two_workers();
    let settings = |words: &[&str]| settings(&factory, dir.path(), words);
    for place in PLACES {
        let refused = settings(&set_at(place, &["--use-worker", "cdx"])).unwrap_err();
        assert!(refused.contains("default, codex"), "{refused}");
        assert_eq!(listed(dir.path()), [], "{place:?}");
        for worker in ["default", "codex"] {
            settings(&set_at(place, &["--use-worker", worker])).unwrap();
            let shown: Vec<_> = listed(dir.path())
                .iter()
                .map(|setting| (setting.value.name(), setting.value.shown()))
                .collect();
            assert_eq!(shown, [("use_worker", worker.to_owned())]);
        }
        settings(&set_at(place, &["--effort", "low"])).unwrap();
        settings(&[&["clear", "--use-worker", "--note", "x"], place].concat()).unwrap();
        assert_eq!(listed(dir.path()).len(), 1, "the effort stays");
        settings(&[&["clear", "--note", "x"], place].concat()).unwrap();
    }
}

#[test]
fn a_factory_that_keeps_the_choice_refuses_a_worker_in_its_own_words_and_takes_a_model() {
    const HOW: &str = "label the issue fold or crease";
    let dir = state_dir();
    let set = set_at(&[], &["--use-worker", "codex"]);
    settings(&two_workers(), dir.path(), &set).unwrap();
    let list = |factory: &Factory| {
        SettingsListed {
            settings: factory.settings_shown(listed(dir.path())),
        }
        .human()
    };
    assert!(!list(&two_workers()).contains("no longer applies"));
    let gone = list(&one_worker());
    assert!(
        gone.contains("no longer applies: f has no worker"),
        "{gone}"
    );
    let keeps = two_workers().keeps_the_choice_of_worker(HOW);
    let kept = list(&keeps);
    assert!(
        kept.contains("no longer applies") && kept.contains(HOW),
        "{kept}"
    );
    let settings = |words: &[&str]| settings(&keeps, dir.path(), words);
    settings(&["clear", "--note", "x"]).unwrap();
    for place in PLACES {
        for worker in ["codex", "default", "cdx"] {
            let refused = settings(&set_at(place, &["--use-worker", worker])).unwrap_err();
            assert!(refused.contains(HOW), "{refused}");
        }
        assert_eq!(listed(dir.path()), []);
        settings(&set_at(place, &["--model", "other", "--worker", "codex"])).unwrap();
        settings(&[&["clear", "--note", "x"], place].concat()).unwrap();
    }
}

fn up(factory: &Factory, os: &Scripted, dir: &Path, words: &[&str]) -> Result<String, String> {
    let acting = Acting::new("overseer-1", "a hard night").unwrap();
    up_acting(factory, os, dir, (&acting, words), &|_| {
        panic!("up waited unasked")
    })
}

fn set_in(dir: &Path) -> Vec<(Option<String>, String)> {
    listed(&dir.join("state"))
        .into_iter()
        .map(|setting| (setting.worker, setting.value.shown()))
        .collect()
}

fn every_worker(value: &str) -> (Option<String>, String) {
    (None, String::from(value))
}

fn has_a_unit(dir: &Path) {
    std::fs::create_dir_all(dir.join("state")).unwrap();
    let mut store = open_store(&dir.join("state"), now()).unwrap();
    Tracker::new(&mut store)
        .add("say hello", "", "issue", now())
        .unwrap();
}

#[test]
fn a_lane_that_claims_as_soon_as_the_keeper_starts_reads_the_effort_up_was_given() {
    let dir = tempfile::tempdir().unwrap();
    has_a_unit(dir.path());
    let os = Scripted::new();
    let (state, read) = (dir.path().join("state"), Arc::new(Mutex::new(Vec::new())));
    let first_session = Arc::clone(&read);
    os.refuse_service_once_installed(move |_| {
        let mut store = open_store(&state, now()).unwrap();
        let day = jiff::SignedDuration::from_hours(24);
        if let Ok(claim) = Tracker::new(&mut store)
            .claim("lane-1", day, now())
            .unwrap()
        {
            let conn = store.sql().unwrap();
            let settings = tracker::session_settings(conn, &claim.unit, "default").unwrap();
            first_session.lock().unwrap().push(settings.effort());
        }
        None
    });
    let words = ["--lanes", "1", "--effort", "high"];
    let said = up(&one_worker(), &os, dir.path(), &words).unwrap();
    assert_eq!(*read.lock().unwrap(), [Some(tracker::Effort::High)]);
    assert!(said.contains("effort high for every worker"), "{said}");
    let set = &listed(&dir.path().join("state"))[0];
    assert_eq!(
        (set.by.as_str(), set.why.as_str()),
        ("overseer-1", "a hard night")
    );
}

#[test]
fn up_with_only_an_effort_leaves_the_rest_of_an_open_run_and_its_unit_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    has_a_unit(dir.path());
    let (factory, os) = (one_worker(), Scripted::new());
    let first = [
        "--lanes", "2", "--until", "8h", "--only", "docs", "--model", "opus", "--effort", "low",
    ];
    up(&factory, &os, dir.path(), &first).unwrap();
    let stands = || {
        let run = open_run(dir.path()).unwrap();
        (run.id, run.lanes, run.until, run.only, run.grace)
    };
    let flight = || {
        let mut store = open_store(&dir.path().join("state"), now()).unwrap();
        let (unit, _) = Tracker::new(&mut store).show(UnitId(1)).unwrap();
        (unit.state, unit.attempt)
    };
    let mut store = open_store(&dir.path().join("state"), now()).unwrap();
    let day = jiff::SignedDuration::from_hours(24);
    Tracker::new(&mut store)
        .claim("lane-1", day, now())
        .unwrap()
        .unwrap();
    let before = (stands(), flight());

    let said = up(&factory, &os, dir.path(), &["--effort", "high"]).unwrap();
    assert!(said.starts_with("changed run 1"), "{said}");
    assert_eq!((stands(), flight()), before);
    let opus = (Some(String::from("default")), String::from("opus"));
    assert_eq!(set_in(dir.path()), [every_worker("high"), opus.clone()]);
    assert!(said.contains("effort high for every worker"), "{said}");
    assert!(said.contains("model opus for worker default"), "{said}");

    let said = up(&factory, &os, dir.path(), &["--lanes", "1"]).unwrap();
    assert!(said.contains("effort high for every worker"), "{said}");
    assert_eq!(set_in(dir.path()), [every_worker("high"), opus]);
}

#[test]
fn up_dry_run_with_an_effort_shows_what_was_set_beside_it_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (factory, os) = (one_worker(), Scripted::new());
    let dry = ["--dry-run", "--effort", "high"];
    let first = [&dry[..], &["--lanes", "1"]].concat();
    let said = up(&factory, &os, dir.path(), &first).unwrap();
    assert!(
        said.contains("set for the run's sessions: effort high for every worker"),
        "{said}"
    );
    assert_eq!(open_run(dir.path()), None);

    let first = ["--lanes", "1", "--effort", "low"];
    up(&factory, &os, dir.path(), &first).unwrap();
    let said = up(&factory, &os, dir.path(), &dry).unwrap();
    assert!(
        said.contains("effort for every worker: low in the run, high with this up"),
        "{said}"
    );
    assert_eq!(set_in(dir.path()), [every_worker("low")]);
}

#[test]
fn up_refuses_what_the_settings_command_refuses_and_opens_no_run() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    let os = Scripted::new();
    for (factory, words, says) in [
        (two_workers(), &["--model", "opus"][..], "default, codex"),
        (
            default_pinned(),
            &["--model", "opus", "--worker", "default"],
            "pull request",
        ),
        (
            two_workers(),
            &["--effort", "low", "--worker", "cdx"],
            "default, codex",
        ),
        (one_worker(), &["--model", "two words"], "no model's name"),
    ] {
        for first in [&["--lanes", "1"][..], &["--dry-run"]] {
            let words = [first, words].concat();
            let refused = up(&factory, &os, dir.path(), &words).unwrap_err();
            assert!(refused.contains(says), "{words:?}: {refused}");
            assert_eq!(open_run(dir.path()), None, "{words:?}");
        }
    }
    let words = ["--lanes", "1", "--effort", "low"];
    let refused = up_of(&one_worker(), &os, dir.path(), &words).unwrap_err();
    assert!(refused.contains("--note"), "{refused}");
    assert_eq!(open_run(dir.path()), None);

    for (words, says) in [
        (&["--effort", "hihg"][..], "xhigh"),
        (&["--worker", "codex"], "--model"),
        (&["--back", "--effort", "low"], "--back"),
    ] {
        let parsed = FactoryCli::try_parse_from(["f", "up"].iter().chain(words));
        let refused = parsed.unwrap_err().to_string();
        assert!(refused.contains(says), "{words:?}: {refused}");
    }
}
