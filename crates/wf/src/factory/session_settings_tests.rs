use std::path::Path;

use clap::Parser;
use jiff::Timestamp;
use lane::Codex;
use tracker::{Runs, Setting, SettingPlace, Tracker, UnitId, Up};

use super::Factory;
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
    Factory::new("f").program("issue", |_, _| panic!("no unit is worked"))
}

fn two_workers() -> Factory {
    one_worker().named_worker("codex", Codex::new("test"))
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
    let cli = FactoryCli::try_parse_from(["f", "settings"].iter().chain(words))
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
        .map(|setting| (setting.worker, setting.value.shown().to_owned()))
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
    let table = SettingsListed { settings: set }.human();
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
