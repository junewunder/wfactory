use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::Path;

use clap::{CommandFactory, FromArgMatches};
use jiff::{SignedDuration, Timestamp};
use lane::{IssueQueue, LaneKind};
use tracker::{Acting, NewUnit, On, Tracker, UnitId};

use super::{Needed, UnitName};
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::{FactoryKnows, execute, open_store};
use crate::factory::Factory;
use crate::output::Output;

const QUEUE: IssueQueue = IssueQueue {
    repository: |_| Ok(String::from("o/r")),
    label: "ready",
    kind: "issue",
    prerequisites: None,
    holds: None,
};
const OTHER_QUEUE: IssueQueue = IssueQueue {
    repository: |_| Ok(String::from("o/tools")),
    ..QUEUE
};
const UNREADABLE_QUEUE: IssueQueue = IssueQueue {
    repository: |_| Err(String::from("no remote")),
    ..QUEUE
};
const KEY: &str = "github:o/r#2";
const THE_ISSUES_UNIT: UnitId = UnitId(1);
const UNIT_TWO: UnitId = UnitId(2);
const SPELLED: [&str; 4] = ["1", KEY, "o/r#2", "issue:2"];
const U: &str = "<the unit>";

const NUMBERS_THAT_NAME_NO_UNIT: &[(&str, &str)] = &[
    ("at cancel", "id"),
    ("at dismiss", "id"),
    ("at run", "id"),
    ("grant", "run"),
    ("hold-for-process", "process"),
    ("hold-for-process", "since_ms"),
    ("job hold", "process"),
    ("job observe", "id"),
    ("job release", "id"),
    ("job show", "id"),
    ("job start", "inside"),
    ("job stop", "id"),
    ("job wait", "ids"),
    ("lander", "run"),
    ("lane", "run"),
    ("log", "job"),
    ("mcp", "effect"),
    ("mcp", "review"),
    ("mcp", "unit"),
    ("report decisions", "run"),
    ("resize", "run"),
    ("run-by-person", "request"),
    ("settle-finding", "finding"),
    ("stack-lander", "run"),
    ("submit", "effect"),
    ("submit", "unit"),
    ("submit-review", "review"),
    ("tracker add", "priority"),
    ("tracker prioritize", "priority"),
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stands {
    Queued,
    Claimed,
    Stuck,
    Parked,
    Exempt,
    NeedsTwo,
    NeededByTwo,
    Set,
}

enum Ends {
    Well,
    Refused,
}

use Ends::{Refused, Well};
use Stands::{Claimed, Exempt, NeededByTwo, NeedsTwo, Parked, Queued, Set, Stuck};

type Row = (
    &'static str,
    &'static str,
    &'static [&'static str],
    Stands,
    Ends,
);

const TAKES_A_UNIT: &[Row] = &[
    (
        "settings set",
        "unit",
        &["--unit", U, "--effort", "low", "--note", "w"],
        Queued,
        Well,
    ),
    (
        "settings clear",
        "unit",
        &["--unit", U, "--note", "w"],
        Set,
        Well,
    ),
    (
        "job wait",
        "then_take",
        &["1", "--then-take", U],
        Queued,
        Refused,
    ),
    ("log", "unit", &["--unit", U], Queued, Refused),
    ("session", "unit", &[U], Queued, Refused),
    ("why", "which", &[U], Queued, Well),
    ("tracker add", "needs", &["x", "--needs", U], Queued, Well),
    ("tracker add", "like", &["--like", U], Queued, Refused),
    ("tracker label", "id", &[U, "+gpu"], Queued, Well),
    ("tracker prioritize", "id", &[U, "5"], Queued, Well),
    ("tracker exempt", "which", &[U, "--why", "w"], Queued, Well),
    ("tracker unexempt", "which", &[U], Exempt, Well),
    ("tracker ask-holder", "which", &[U], Queued, Refused),
    ("tracker show", "id", &[U], Queued, Well),
    ("tracker steps", "id", &[U], Queued, Well),
    ("tracker when", "ids", &[U], Queued, Well),
    ("tracker wait", "ids", &[U], Stuck, Well),
    ("tracker need", "id", &[U, "2"], Queued, Well),
    ("tracker need", "on", &["2", U], Queued, Well),
    ("tracker unneed", "id", &[U, "2"], NeedsTwo, Well),
    ("tracker unneed", "on", &["2", U], NeededByTwo, Well),
    (
        "tracker question add",
        "blocks",
        &["Keep it?", "--blocks", U],
        Queued,
        Well,
    ),
    ("tracker renew", "id", &[U, "--attempt", "1"], Claimed, Well),
    (
        "tracker finish",
        "id",
        &[U, "--attempt", "1"],
        Claimed,
        Well,
    ),
    (
        "tracker release",
        "id",
        &[U, "--attempt", "1", "--reason", "w"],
        Claimed,
        Well,
    ),
    (
        "tracker escalate",
        "id",
        &[U, "--attempt", "1", "--reason", "w"],
        Claimed,
        Well,
    ),
    ("tracker requeue", "id", &[U], Stuck, Well),
    ("tracker note", "id", &[U, "tried"], Queued, Well),
    ("tracker edit", "id", &[U, "--title", "x"], Queued, Refused),
    ("tracker tell", "id", &[U, "look"], Queued, Refused),
    ("tracker park", "id", &[U], Queued, Well),
    ("tracker recall", "id", &[U], Queued, Refused),
    ("tracker unpark", "id", &[U], Parked, Well),
    ("tracker done", "id", &[U, "--on-my-word"], Stuck, Well),
    ("tracker drop", "id", &[U], Queued, Well),
];

const UNDO: Row = ("tracker undo", "id", &[U, "--why", "w"], Queued, Refused);

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn factory_with(state: &Path, stands: Stands) {
    let mut store = open_store(state, now()).unwrap();
    let mut tracker = Tracker::new(&mut store);
    let new = |title| NewUnit {
        title,
        body: "",
        kind: "issue",
        needs: &[],
        starts_from: None,
        payload: None,
        labels: &[],
        priority: 0,
    };
    tracker.ensure(KEY, &new("Fold the map"), now()).unwrap();
    let id = THE_ISSUES_UNIT;
    if matches!(stands, Claimed | Stuck) {
        tracker
            .claim("me", SignedDuration::from_hours(1), now())
            .unwrap()
            .unwrap();
    }
    tracker
        .add("Air the tent", "", "issue", now())
        .map(|two| assert_eq!(two, UNIT_TWO))
        .unwrap();
    match stands {
        Queued | Claimed => {}
        Stuck => drop(tracker.escalate(id, 1, "why", now()).unwrap()),
        Parked => drop(tracker.park(id, "", now()).unwrap()),
        Exempt => drop(
            tracker
                .acting(&Acting::new("owner", "w").unwrap())
                .exempt(KEY, now())
                .unwrap(),
        ),
        Set => {
            let low = tracker::NewSetting {
                worker: None,
                value: tracker::SettingValue::Effort(tracker::Effort::Low),
            };
            tracker::Runs::new(&mut store)
                .acting(&Acting::new("owner", "w").unwrap())
                .set(tracker::SetFor::Unit(id), &[low], now())
                .unwrap();
        }
        NeedsTwo => drop(tracker.need(id, &On::Unit(UNIT_TWO), now()).unwrap()),
        NeededByTwo => drop(tracker.need(UNIT_TWO, &On::Unit(id), now()).unwrap()),
    }
}

fn runs(state: &Path, words: &[&str], queues: &[IssueQueue]) -> Result<(), String> {
    let cli = FactoryCli::command_built_once().try_get_matches_from(["toy"].iter().chain(words));
    let cli = cli
        .and_then(|matches| FactoryCli::from_arg_matches(&matches))
        .map_err(|refused| refused.to_string())?;
    let factory = || {
        queues.iter().fold(Factory::new("toy"), |toy, queue| {
            toy.issue_lane("issues", *queue)
        })
    };
    if let FactoryCommand::Session(args) = &cli.command {
        let root = crate::logging::git_toplevel();
        return factory()
            .write_sessions(
                args,
                root.as_deref(),
                state,
                now(),
                true,
                &mut std::io::sink(),
            )
            .map_err(|error| format!("{error:#}"));
    }
    if let FactoryCommand::Settings(command) = &cli.command {
        return factory()
            .session_settings(
                command,
                &cli.acting().unwrap(),
                state,
                &now,
                Output::of(true),
            )
            .map(drop)
            .map_err(|error| format!("{error:#}"));
    }
    if let FactoryCommand::Why(args) = &cli.command {
        return factory()
            .why_from_the_store_alone(&args.which, state, now())
            .map(drop)
            .map_err(|error| format!("{error:#}"));
    }
    let FactoryCommand::Wf(command) = &cli.command else {
        panic!("{words:?} is wf's own command");
    };
    let lane_kinds: Vec<LaneKind> = queues
        .iter()
        .map(|queue| LaneKind::issues("issues", *queue))
        .collect();
    execute(
        command,
        state,
        &now,
        0,
        &FactoryKnows {
            lane_kinds: &lane_kinds,
            ..FactoryKnows::default()
        },
        &cli.acting().unwrap(),
        Output::of(true),
    )
    .map(drop)
    .map_err(|error| format!("{error:#}"))
}

fn everything_kept(state: &Path) -> String {
    let mut store = open_store(state, now()).unwrap();
    let tracker = Tracker::new(&mut store);
    let units: Vec<_> = tracker
        .list(None)
        .unwrap()
        .iter()
        .map(|unit| {
            (
                tracker.show(unit.id).unwrap(),
                tracker.needs(unit.id, now()).unwrap(),
            )
        })
        .collect();
    let questions = tracker.questions().unwrap();
    let exempt = tracker::exemptions(store.sql().unwrap()).unwrap();
    let settings = tracker::settings_in_force(store.sql().unwrap()).unwrap();
    format!("{units:?} {questions:?} {exempt:?} {settings:?}")
}

fn arguments(command: &clap::Command, path: &str) -> Vec<(String, String, clap::Arg)> {
    let own = command.get_arguments().map(|argument| {
        (
            path.to_owned(),
            argument.get_id().to_string(),
            argument.clone(),
        )
    });
    let below = command
        .get_subcommands()
        .flat_map(|sub| arguments(sub, format!("{path} {}", sub.get_name()).trim_start()));
    own.chain(below).collect()
}

fn reads<T: 'static>(argument: &clap::Arg) -> bool {
    argument.get_value_parser().type_id() == TypeId::of::<T>()
}

#[test]
fn every_command_that_takes_a_unit_takes_all_four_spellings() {
    let arguments = arguments(&FactoryCli::command(), "");
    let numbers: Vec<(&str, &str)> = arguments
        .iter()
        .filter(|(_, _, argument)| reads::<i64>(argument))
        .map(|(command, name, _)| (command.as_str(), name.as_str()))
        .collect();
    let unlisted: Vec<_> = numbers
        .iter()
        .filter(|number| !NUMBERS_THAT_NAME_NO_UNIT.contains(number))
        .collect();
    assert!(
        unlisted.is_empty(),
        "these arguments are read as bare numbers: {unlisted:?}. If one names a unit, make its type UnitName and give it a row in TAKES_A_UNIT; if not, list it in NUMBERS_THAT_NAME_NO_UNIT"
    );
    let named: BTreeSet<(&str, &str)> = arguments
        .iter()
        .filter(|(_, _, argument)| reads::<UnitName>(argument) || reads::<Needed>(argument))
        .map(|(command, name, _)| (command.as_str(), name.as_str()))
        .collect();
    let rows = || TAKES_A_UNIT.iter().chain([&UNDO]);
    assert_eq!(
        named,
        rows()
            .map(|(command, name, ..)| (*command, *name))
            .collect(),
        "TAKES_A_UNIT has one row for each argument that names a unit"
    );
    let mut made: BTreeMap<Stands, tempfile::TempDir> = BTreeMap::new();
    for (command, name, words, stands, ends) in rows() {
        let made = made.entry(*stands).or_insert_with(|| {
            let dir = tempfile::tempdir().unwrap();
            factory_with(dir.path(), *stands);
            dir
        });
        let did = SPELLED.map(|spelled| {
            let dir = tempfile::tempdir().unwrap();
            for file in std::fs::read_dir(made.path()).unwrap() {
                let file = file.unwrap();
                if file.file_type().unwrap().is_file() {
                    std::fs::copy(file.path(), dir.path().join(file.file_name())).unwrap();
                }
            }
            let words: Vec<&str> = command
                .split(' ')
                .chain(
                    words
                        .iter()
                        .map(|word| if *word == U { spelled } else { word }),
                )
                .collect();
            let ended = runs(dir.path(), &words, &[QUEUE])
                .map_err(|refused| refused.replace(&dir.path().display().to_string(), "STATE"));
            (ended, everything_kept(dir.path()))
        });
        let [by_id, others @ ..] = &did;
        assert_eq!(
            by_id.0.is_ok(),
            matches!(ends, Well),
            "{command} {name}: {:?}",
            by_id.0
        );
        for (spelled, other) in SPELLED[1..].iter().zip(others) {
            assert_eq!(other, by_id, "{command} takes {name} as {spelled}");
        }
    }
}

fn state_of(state: &Path, id: UnitId) -> String {
    let mut store = open_store(state, now()).unwrap();
    let (unit, _) = Tracker::new(&mut store).show(id).unwrap();
    unit.state.to_string()
}

#[test]
fn a_plain_number_is_an_id_even_when_that_issue_has_a_unit() {
    let dir = tempfile::tempdir().unwrap();
    factory_with(dir.path(), Queued);
    runs(dir.path(), &["tracker", "park", "2"], &[QUEUE]).unwrap();
    assert_eq!(state_of(dir.path(), UNIT_TWO), "parked");
    assert_eq!(state_of(dir.path(), THE_ISSUES_UNIT), "queued");
}

#[test]
fn a_name_that_finds_no_unit_says_why() {
    let dir = tempfile::tempdir().unwrap();
    factory_with(dir.path(), Queued);
    let show = |name: &str, queues: &[IssueQueue]| {
        runs(dir.path(), &["tracker", "show", name], queues).unwrap_err()
    };
    let two = show("issue:2", &[QUEUE, OTHER_QUEUE]);
    assert!(two.contains("o/r#2 or o/tools#2"), "{two}");
    for name in ["issue:9", "o/r#9", "github:o/r#9"] {
        let untaken = show(name, &[QUEUE]);
        assert!(
            untaken.contains("o/r#9 has no unit: no lane has taken it yet"),
            "{untaken}"
        );
    }
    let plain = show("issue:2", &[]);
    assert!(plain.contains("write OWNER/REPO#2"), "{plain}");
    let hash = show("#2", &[QUEUE]);
    assert!(hash.contains("write issue:2"), "{hash}");
    let key = show("mage/fireball", &[QUEUE]);
    assert!(key.contains("no unit has the key"), "{key}");
    let need = runs(dir.path(), &["tracker", "need", "1", "review"], &[QUEUE]).unwrap_err();
    assert!(need.contains("q:NAME"), "{need}");
    runs(dir.path(), &["tracker", "show", "issue:2"], &[QUEUE, QUEUE]).unwrap();
    runs(dir.path(), &["tracker", "show", "O/R#2"], &[QUEUE]).unwrap();
    runs(
        dir.path(),
        &["tracker", "exempt", "issue:9", "--why", "w"],
        &[QUEUE],
    )
    .unwrap();
}

#[test]
fn an_issue_with_no_unit_or_only_a_dropped_one_can_be_prioritized() {
    let dir = tempfile::tempdir().unwrap();
    factory_with(dir.path(), Queued);
    let prioritize = |words: &[&str], queues: &[IssueQueue]| {
        runs(
            dir.path(),
            &[&["tracker", "prioritize"][..], words].concat(),
            queues,
        )
    };
    let kept = || {
        let store = open_store(dir.path(), now()).unwrap();
        let kept = tracker::kept_priorities(store.sql().unwrap()).unwrap();
        kept.into_iter()
            .map(|kept| (kept.key, kept.priority))
            .collect::<Vec<_>>()
    };
    prioritize(&["issue:2", "--first"], &[QUEUE]).unwrap();
    assert!(kept().is_empty(), "its unit has the priority");
    prioritize(&["O/R#9", "5"], &[QUEUE]).unwrap();
    assert_eq!(kept(), [(String::from("github:o/r#9"), 5)]);
    runs(dir.path(), &["tracker", "drop", "1"], &[QUEUE]).unwrap();
    prioritize(&["issue:2", "--first"], &[QUEUE]).unwrap();
    assert_eq!(kept()[1], (KEY.to_owned(), 6));
    let units = Tracker::new(&mut open_store(dir.path(), now()).unwrap())
        .list(None)
        .unwrap();
    assert_eq!(units.len(), 2, "no unit was made");

    let elsewhere = prioritize(&["x/y#7", "5"], &[QUEUE]).unwrap_err();
    assert!(
        elsewhere.contains("no lane of this factory takes issues of x/y"),
        "{elsewhere}"
    );
    let plain = prioritize(&["o/r#7", "5"], &[]).unwrap_err();
    assert!(plain.contains("the factory's own command"), "{plain}");
    for words in [&["issue:9"][..], &["issue:9", "5", "--first"]] {
        prioritize(words, &[QUEUE]).unwrap_err();
    }
    assert_eq!(kept().len(), 2);
}

#[test]
fn an_issue_with_no_unit_can_be_parked_for_a_length_and_a_unit_cannot() {
    let dir = tempfile::tempdir().unwrap();
    factory_with(dir.path(), Queued);
    let run = |words: &[&str]| runs(dir.path(), &[&["tracker"][..], words].concat(), &[QUEUE]);
    let parked = || {
        let store = open_store(dir.path(), now()).unwrap();
        let parked = tracker::parked_issues(store.sql().unwrap(), now()).unwrap();
        parked
            .into_iter()
            .map(|parked| (parked.key, parked.until, parked.by, parked.why))
            .collect::<Vec<_>>()
    };
    let nine = |until| {
        let key = String::from("github:o/r#9");
        (key, until, String::from("owner"), String::from("mine"))
    };
    run(&["park", "O/R#9", "--for", "12h", "--note", "mine"]).unwrap();
    let until = now() + SignedDuration::from_hours(12);
    assert_eq!(parked(), [nine(Some(until))]);
    run(&["park", "issue:9", "--note", "mine"]).unwrap();
    assert_eq!(parked(), [nine(None)]);
    run(&["unpark", "issue:9"]).unwrap();
    assert!(parked().is_empty());
    let again = run(&["unpark", "issue:9"]).unwrap_err();
    assert!(again.contains("is not parked"), "{again}");

    for name in ["1", "issue:2"] {
        let refused = run(&["park", name, "--for", "12h"]).unwrap_err();
        assert!(refused.contains("park it without --for"), "{refused}");
    }
    assert_eq!(state_of(dir.path(), THE_ISSUES_UNIT), "queued");
    run(&["park", "issue:2"]).unwrap();
    assert_eq!(state_of(dir.path(), THE_ISSUES_UNIT), "parked");
    assert!(parked().is_empty(), "its unit is parked");
}

#[test]
fn an_exempted_issue_is_matched_against_the_queues_that_can_be_read() {
    let dir = tempfile::tempdir().unwrap();
    factory_with(dir.path(), Queued);
    for queues in [[QUEUE, UNREADABLE_QUEUE], [UNREADABLE_QUEUE, QUEUE]] {
        let run = |words: &[&str]| runs(dir.path(), words, &queues);
        let exempt = || {
            let store = open_store(dir.path(), now()).unwrap();
            let exempt = tracker::exemptions(store.sql().unwrap()).unwrap();
            exempt.into_iter().map(|one| one.key).collect::<Vec<_>>()
        };
        run(&["tracker", "exempt", "O/R#7", "--why", "w"]).unwrap();
        assert_eq!(exempt(), ["github:o/r#7"]);
        let elsewhere = run(&["tracker", "exempt", "x/y#7", "--why", "w"]).unwrap_err();
        assert!(
            elsewhere.contains("no lane of this factory takes issues of x/y"),
            "{elsewhere}"
        );
        assert_eq!(exempt(), ["github:o/r#7"]);
        run(&["tracker", "unexempt", "O/R#7"]).unwrap();
        assert!(exempt().is_empty());
        let here = run(&["tracker", "show", "issue:2"]).unwrap_err();
        assert!(here.contains("no remote"), "{here}");
    }
}

#[test]
fn a_missing_unit_is_answered_with_how_to_write_an_issue() {
    let refused = |words: &[&str]| {
        let words = ["toy"].iter().chain(words).map(OsString::from);
        crate::meant::matches(FactoryCli::command(), FactoryCli::command, words)
            .unwrap_err()
            .to_string()
    };
    for words in [
        &["tracker", "requeue"][..],
        &["tracker", "prioritize"],
        &["tracker", "when"],
        &["tracker", "need", "1"],
        &["tracker", "add", "--like"],
    ] {
        let said = refused(words);
        assert!(said.contains("write issue:N"), "{words:?}: {said}");
    }
    for words in [
        &["tracker", "label", "1"][..],
        &["tracker", "finish", "1"],
        &["job", "show"],
    ] {
        let said = refused(words);
        assert!(!said.contains("issue:N"), "{words:?}: {said}");
    }
}

#[test]
fn a_plan_needs_units_by_every_spelling_and_its_own_entries_come_first() {
    let dir = tempfile::tempdir().unwrap();
    factory_with(dir.path(), Queued);
    let plan = dir.path().join("plan.jsonl");
    let path = plan.display().to_string();
    let add = |text: String| {
        std::fs::write(&plan, text).unwrap();
        runs(dir.path(), &["tracker", "add", "--file", &path], &[QUEUE])
    };
    for spelled in SPELLED {
        add(format!(r#"{{"title":"Call it","needs":["{spelled}"]}}"#)).unwrap();
    }
    let own = r#"{"name":"o/r#2","title":"Named so"}"#;
    add(format!(
        "{own}\n{}",
        r#"{"title":"Last","needs":["o/r#2"]}"#
    ))
    .unwrap();
    let mut store = open_store(dir.path(), now()).unwrap();
    let tracker = Tracker::new(&mut store);
    let needs = |id| tracker.needs(UnitId(id), now()).unwrap()[0].on.to_string();
    for unit in 3..=6 {
        assert!(needs(unit).contains("(unit 1,"), "{}", needs(unit));
    }
    assert!(needs(8).contains("(unit 7,"), "{}", needs(8));
    let untaken = add(String::from(r#"{"title":"Call it","needs":["issue:9"]}"#)).unwrap_err();
    assert!(
        untaken.contains("line 1") && untaken.contains("no lane has taken it yet"),
        "{untaken}"
    );
}
