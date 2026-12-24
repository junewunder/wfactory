use std::ffi::OsString;
use std::path::Path;

use clap::error::ErrorKind;
use clap::{Command, CommandFactory, FromArgMatches};
use jiff::{SignedDuration, Timestamp};
use tracing_subscriber::prelude::*;
use tracker::{NewQuestion, Tracker};

use super::Factory;
use crate::cli::{Cli, FactoryCli, FactoryCommand, TrackerCommand};
use crate::commands::open_store;
use crate::meant::MEANT;
use crate::output::Output;

const NOW: i64 = 1_800_000_000;
const QUERY: &str = "SELECT count(*) FROM event";

enum Gives {
    SameAs(&'static [&'static str]),
    Says(&'static str),
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

fn asked(factory: &Factory, words: &[&str]) -> Result<clap::ArgMatches, clap::Error> {
    let command = || FactoryCli::command().name("toy");
    factory.asked(
        command(),
        command,
        ["toy"]
            .iter()
            .chain(words)
            .map(|word| OsString::from(*word)),
    )
}

fn parsed(words: &[&str]) -> Result<FactoryCli, clap::Error> {
    asked(&Factory::new("toy"), words).and_then(|matches| FactoryCli::from_arg_matches(&matches))
}

fn asks_at(state_dir: &Path, seconds: &[i64]) {
    let mut store = open_store(state_dir, at(NOW)).unwrap();
    for second in seconds {
        let question = NewQuestion {
            title: &format!("Asked at {second}?"),
            detail: "",
            name: None,
            options: &[],
            default: None,
            asked_by: None,
            blocks: &[],
        };
        Tracker::new(&mut store)
            .add_question(&question, at(*second))
            .unwrap();
    }
}

fn runs(command: &crate::cli::Command, state_dir: &Path, now: Timestamp) -> anyhow::Result<String> {
    let code = crate::commands::execute(
        command,
        state_dir,
        &|| now,
        0,
        &crate::commands::FactoryKnows::default(),
        &tracker::Acting::default(),
        Output::of(true),
    )?;
    Ok(format!("{code:?}"))
}

fn does(state_dir: &Path, words: &[&str]) -> Result<String, String> {
    let cli = parsed(words).map_err(|refused| refused.to_string())?;
    let failed = |error: anyhow::Error| format!("{error:#}");
    match &cli.command {
        FactoryCommand::News(args) => {
            let mut store = open_store(state_dir, at(NOW)).map_err(failed)?;
            let news = Factory::new("toy")
                .news_asked(args, &mut store, at(NOW))
                .map_err(failed)?;
            Ok(serde_json::to_string(&news).unwrap())
        }
        FactoryCommand::Wf(crate::cli::Command::Checks(checks)) => {
            Ok(format!("checks at {:?}", checks.commit()))
        }
        FactoryCommand::Wf(crate::cli::Command::Tracker(TrackerCommand::List {
            state,
            labels,
            ..
        })) => Ok(format!("lists {state:?} {labels:?}")),
        FactoryCommand::Wf(command @ crate::cli::Command::Log { .. }) => {
            runs(command, state_dir, at(NOW)).map_err(failed)
        }
        command => Ok(format!("{command:?}")),
    }
}

#[test]
fn every_spelling_people_reach_for_works_or_names_the_right_one() {
    let dir = tempfile::tempdir().unwrap();
    asks_at(dir.path(), &[NOW - 7300, NOW - 7200, NOW - 60]);
    for (said, gives) in [
        (
            &["tracker", "drop", "1", "--why", "moot"][..],
            Gives::SameAs(&["tracker", "drop", "1", "--note", "moot"]),
        ),
        (
            &["tracker", "drop", "1", "--why", "moot", "--note", "old"],
            Gives::Says("--note"),
        ),
        (
            &["checks", "c0ffee"],
            Gives::SameAs(&["checks", "--at", "c0ffee"]),
        ),
        (
            &["checks", "c0ffee", "--at", "main"],
            Gives::Says("cannot be used with"),
        ),
        (
            &["news", "--since", "2h"],
            Gives::SameAs(&["news", "--after", "0.1.1799992799999"]),
        ),
        (
            &["log", "--since", "2h", "--sql", QUERY],
            Gives::Says("`at >= 1799992800000000` on event"),
        ),
        (
            &["tracker", "take"],
            Gives::Says("the command for this is `toy tracker claim`"),
        ),
        (
            &["--state-dir", "tracker", "--json", "tracker", "take", "7"],
            Gives::Says("the command for this is `toy tracker claim`"),
        ),
        (
            &["tracker", "list", "--all"],
            Gives::SameAs(&["tracker", "list"]),
        ),
        (
            &["show", "7"],
            Gives::Says("the command for this is `toy tracker show`"),
        ),
        (
            &["queue"],
            Gives::Says("the command for this is `toy tracker list`"),
        ),
    ] {
        let did = does(dir.path(), said);
        match gives {
            Gives::SameAs(words) => {
                assert!(did.is_ok(), "{said:?}: {did:?}");
                assert_eq!(did, does(dir.path(), words), "{said:?}");
            }
            Gives::Says(what) => assert!(
                did.as_ref().is_err_and(|refused| refused.contains(what)),
                "{said:?}: {did:?}"
            ),
        }
    }
}

fn count(state_dir: &Path, table: &str, condition: &str) -> i64 {
    let state = state_dir.join(crate::commands::DATABASE_FILE);
    let reader = logdb::Reader::open(&crate::log_path(state_dir), Some(&state)).unwrap();
    let query = format!("SELECT count(*) FROM {table} WHERE {condition}");
    let rows = reader.query(&query).unwrap().rows;
    rows[0][0].as_i64().unwrap()
}

fn writes_a_row_to_every_table(state_dir: &Path) -> Timestamp {
    let mut store = open_store(state_dir, at(NOW)).unwrap();
    let log = crate::log_path(state_dir);
    let (layer, guard) =
        logdb::open(&log, String::from("test"), |error| panic!("{error}")).unwrap();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
        let _span = tracing::info_span!("cmd", command = "log").entered();
        tracing::info!(name: "transition", machine = "unit", id = 1);
    });
    drop(guard);
    let newest = logdb::Reader::open(&log, None)
        .unwrap()
        .query("SELECT max(at) FROM event")
        .unwrap();
    let written = Timestamp::from_microsecond(newest.rows[0][0].as_i64().unwrap()).unwrap();
    let mut tracker = Tracker::new(&mut store);
    let unit = tracker.add("Fold the map", "", "task", written).unwrap();
    tracker.drop_unit(unit, "moot", written).unwrap();
    let change = store.change().unwrap();
    change
        .sql()
        .execute(
            "INSERT INTO job (name, state, spec, launched_at) VALUES ('job-1', 'running', '{}', ?1)",
            [written.as_millisecond()],
        )
        .unwrap();
    change.commit().unwrap();
    written
}

#[test]
fn every_condition_shown_for_since_with_sql_splits_its_table_at_that_moment() {
    let dir = tempfile::tempdir().unwrap();
    let written = writes_a_row_to_every_table(dir.path());
    let FactoryCommand::Wf(log) = parsed(&["log", "--since", "2h", "--sql", QUERY])
        .unwrap()
        .command
    else {
        panic!("log is wf's own command");
    };
    for (hours_later, finds_the_row) in [(1, true), (3, false)] {
        let now = written + SignedDuration::from_hours(hours_later);
        let refused = runs(&log, dir.path(), now).unwrap_err().to_string();
        let pieces: Vec<&str> = refused.split('`').skip(1).collect();
        let shown: Vec<(&str, &str)> = pieces
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[condition, after]| {
                let table = after.trim_start_matches(" on ");
                (*condition, table.split([',', ';']).next().unwrap())
            })
            .collect();
        let tables: Vec<&str> = shown.iter().map(|(_, table)| *table).collect();
        assert_eq!(
            tables,
            [
                "event",
                "transition",
                "span",
                "command",
                "state.unit",
                "state.job",
                "state.transition"
            ],
            "{refused}"
        );
        for (condition, table) in shown {
            assert_eq!(count(dir.path(), table, "true"), 1, "{table}");
            assert_eq!(
                count(dir.path(), table, condition) == 1,
                finds_the_row,
                "`{condition}` on {table}, for a row written {hours_later}h before now: give the time in the unit that table keeps"
            );
        }
    }
}

#[test]
fn a_guess_is_answered_only_where_it_was_made() {
    for words in [&["job", "queue"][..], &["take"], &["schedule", "show"]] {
        let refused = parsed(words).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::InvalidSubcommand, "{words:?}");
        assert!(
            !refused.to_string().contains("the command for this is"),
            "{words:?}: {refused}"
        );
    }
}

#[test]
fn the_tree_of_commands_is_built_again_only_for_a_name_no_command_has() {
    for (words, times) in [
        (&["tracker", "list"][..], 0),
        (&["--version"], 0),
        (&["tracker", "--help"], 0),
        (&["tracker", "show"], 0),
        (&["tracker", "list", "--nothing"], 0),
        (&["tracker", "take"], 1),
        (&["nothing"], 1),
    ] {
        let built = std::cell::Cell::new(0);
        let build_again = || {
            built.set(built.get() + 1);
            FactoryCli::command().name("toy")
        };
        let said = ["toy"].iter().chain(words).map(OsString::from);
        let _ = Factory::new("toy").asked(FactoryCli::command().name("toy"), build_again, said);
        assert_eq!(
            built.get(),
            times,
            "{words:?}: every start of a command pays for a tree of commands built for nothing, so build it again only to name what an unknown command meant"
        );
    }
}

fn has(command: &Command, words: &[&str]) -> bool {
    let mut at = command;
    words.iter().all(|word| {
        at.find_subcommand(word).is_some_and(|below| {
            at = below;
            true
        })
    })
}

#[test]
fn every_command_meant_exists_and_no_guess_is_a_command() {
    for (name, command) in [("wf", Cli::command()), ("a factory", FactoryCli::command())] {
        for (guess, meant) in MEANT {
            assert!(
                has(&command, meant),
                "MEANT in crates/wf/src/meant.rs answers {guess:?} with {meant:?}, which {name} does not have: write the command's new name there"
            );
            assert!(
                !has(&command, guess),
                "{name} has the command {guess:?}, so its row in MEANT in crates/wf/src/meant.rs is never read: remove the row"
            );
        }
    }
}

#[test]
fn a_factorys_own_show_and_queue_win_over_the_commands_meant() {
    let own = |name: &'static str| {
        Command::new(name)
            .about("Use it to look at the factory's own")
            .arg(clap::Arg::new("id"))
    };
    let factory = Factory::new("toy")
        .command(own("show"), |_, _| Ok(()))
        .command(own("line").alias("queue"), |_, _| Ok(()));
    for (word, runs) in [("show", "show"), ("queue", "line")] {
        let matches = asked(&factory, &[word, "7"]).unwrap();
        let (name, given) = matches.subcommand().unwrap();
        assert_eq!(name, runs);
        assert_eq!(given.get_one::<String>("id").unwrap(), "7");
    }
}

#[test]
fn news_since_a_time_is_news_after_the_cursor_of_that_time() {
    let dir = tempfile::tempdir().unwrap();
    asks_at(dir.path(), &[NOW - 7300, NOW - 7200, NOW - 60]);
    let mut store = open_store(dir.path(), at(NOW)).unwrap();
    let mut news = |words: &[&str]| {
        let cli = parsed(&[&["news"], words].concat()).unwrap();
        let FactoryCommand::News(args) = cli.command else {
            panic!("news parses as news");
        };
        Factory::new("toy").news_asked(&args, &mut store, at(NOW))
    };
    let moment = at(NOW - 7200).to_string();
    let cursor = news(&["--upto", &moment]).unwrap().cursor.to_string();
    let after = serde_json::to_value(news(&["--after", &cursor]).unwrap()).unwrap();
    let titles: Vec<&str> = after["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["title"].as_str())
        .collect();
    assert_eq!(titles.len(), 2, "{after}");
    for since in [moment.as_str(), "2h"] {
        let told = serde_json::to_value(news(&["--since", since]).unwrap()).unwrap();
        assert_eq!(told, after, "{since}");
    }
    let early = news(&["--since", &at(NOW + 60).to_string()]).unwrap_err();
    assert!(early.to_string().contains("still to come"), "{early}");
    let both = parsed(&["news", "--since", "2h", "--after", &cursor]).unwrap_err();
    assert_eq!(both.kind(), ErrorKind::ArgumentConflict);
}

fn notes_without_why(command: &Command, path: &str) -> Vec<String> {
    let says_why = |arg: &&clap::Arg| {
        arg.get_long() == Some("note")
            && arg
                .get_help()
                .is_some_and(|help| help.to_string().starts_with("Why"))
    };
    let answers_to_why = |arg: &clap::Arg| {
        arg.get_all_aliases()
            .is_some_and(|aliases| aliases.contains(&"why"))
    };
    command
        .get_arguments()
        .filter(says_why)
        .filter(|arg| !answers_to_why(arg))
        .map(|_| path.to_owned())
        .chain(
            command
                .get_subcommands()
                .flat_map(|sub| notes_without_why(sub, &format!("{path} {}", sub.get_name()))),
        )
        .collect()
}

#[test]
fn every_note_that_says_why_takes_why_and_the_help_shows_no_second_name() {
    let mut command = FactoryCli::command();
    let without = notes_without_why(&command, "toy");
    assert!(
        without.is_empty(),
        "Give --note the alias \"why\", as on the other commands whose note says why: {without:?}"
    );
    command.build();
    for (words, hidden) in [
        (&["tracker", "drop"][..], "--why"),
        (&["checks"], "[COMMIT]"),
        (&["tracker", "list"], "--all"),
    ] {
        let mut at = &mut command;
        for word in words {
            at = at.find_subcommand_mut(word).unwrap();
        }
        let help = at.render_long_help().to_string();
        assert!(!help.contains(hidden), "{words:?}: {help}");
    }
}
