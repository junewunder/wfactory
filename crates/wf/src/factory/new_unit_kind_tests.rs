use clap::Parser;
use jiff::Timestamp;
use lane::{Cx, Outcome, Stop};
use tracker::{Acting, NewUnit, Tracker, Unit};

use super::Factory;
use crate::cli::Cli;
use crate::commands::{FactoryKnows, execute, open_store};
use crate::output::Output;

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn works_nothing(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    panic!("no unit is worked")
}

struct Queue {
    dir: tempfile::TempDir,
    kinds: Option<Vec<String>>,
}

impl Queue {
    fn of_a_factory_working(kinds: &[&str]) -> Queue {
        let factory = kinds.iter().fold(Factory::new("f"), |factory, kind| {
            factory.program(kind, works_nothing)
        });
        Queue {
            dir: tempfile::tempdir().unwrap(),
            kinds: Some(factory.program_kinds()),
        }
    }

    fn of_plain_wf() -> Queue {
        Queue {
            dir: tempfile::tempdir().unwrap(),
            kinds: None,
        }
    }

    fn adds(&self, words: &[&str]) -> Result<(), String> {
        let cli = Cli::try_parse_from([&["wf", "tracker", "add"], words].concat()).unwrap();
        let knows = FactoryKnows {
            kinds: self.kinds.as_deref(),
            ..FactoryKnows::default()
        };
        execute(
            &cli.command,
            self.dir.path(),
            &now,
            0,
            &knows,
            &Acting::new("owner", "").unwrap(),
            Output::of(true),
        )
        .map(drop)
        .map_err(|error| format!("{error:#}"))
    }

    fn holds_from_code(&self, kind: &str, key: &str) {
        let new = NewUnit {
            title: "from code",
            body: "",
            kind,
            needs: &[],
            starts_from: None,
            payload: None,
            labels: &[],
            priority: 0,
        };
        let mut store = open_store(self.dir.path(), now()).unwrap();
        Tracker::new(&mut store).ensure(key, &new, now()).unwrap();
    }

    fn kinds_queued(&self) -> Vec<String> {
        let mut store = open_store(self.dir.path(), now()).unwrap();
        let units = Tracker::new(&mut store).list(None).unwrap();
        units.into_iter().map(|unit| unit.kind).collect()
    }
}

#[test]
fn a_factory_with_one_program_adds_its_kind_unasked_and_refuses_another_by_naming_it() {
    let queue = Queue::of_a_factory_working(&["recipe"]);
    let refused = queue.adds(&["cake", "--kind", "recpie"]).unwrap_err();
    assert_eq!(
        refused,
        "this factory has no program for kind \"recpie\": its kinds are recipe"
    );
    assert!(queue.kinds_queued().is_empty());
    queue.adds(&["cake"]).unwrap();
    queue.adds(&["pie", "--kind", "recipe"]).unwrap();
    assert_eq!(queue.kinds_queued(), ["recipe", "recipe"]);
}

#[test]
fn with_no_kind_given_a_factory_of_several_takes_unit_or_refuses_and_lists_them() {
    let queue = Queue::of_a_factory_working(&["menu", "recipe"]);
    let refused = queue.adds(&["cake"]).unwrap_err();
    assert!(
        refused.contains("--kind") && refused.contains("menu, recipe"),
        "{refused}"
    );
    assert!(queue.kinds_queued().is_empty());
    let queue = Queue::of_a_factory_working(&["recipe", "unit"]);
    queue.adds(&["cake"]).unwrap();
    assert_eq!(queue.kinds_queued(), ["unit"]);
}

#[test]
fn a_factory_with_no_programs_refuses_every_add() {
    let queue = Queue::of_a_factory_working(&[]);
    for words in [&["cake"][..], &["cake", "--kind", "unit"]] {
        let refused = queue.adds(words).unwrap_err();
        assert!(refused.contains("it registers none"), "{refused}");
    }
    assert!(queue.kinds_queued().is_empty());
}

#[test]
fn a_key_of_an_open_unit_shows_it_whatever_kind_is_asked_for_and_a_dropped_one_does_not() {
    let queue = Queue::of_a_factory_working(&["menu", "recipe"]);
    queue.holds_from_code("gone", "cakes/plain");
    let again = ["cake", "--key", "cakes/plain"];
    queue.adds(&again).unwrap();
    queue
        .adds(&[&again[..], &["--kind", "recpie"]].concat())
        .unwrap();
    assert_eq!(queue.kinds_queued(), ["gone"]);
    let mut store = open_store(queue.dir.path(), now()).unwrap();
    Tracker::new(&mut store)
        .drop_unit(tracker::UnitId(1), "not now", now())
        .unwrap();
    queue.adds(&again).unwrap_err();
    assert_eq!(queue.kinds_queued(), ["gone"]);
}

#[test]
fn a_unit_like_one_of_a_kind_the_factory_lost_needs_a_kind_it_works() {
    let queue = Queue::of_a_factory_working(&["recipe"]);
    queue.holds_from_code("gone", "cakes/plain");
    let refused = queue.adds(&["--like", "1"]).unwrap_err();
    assert!(refused.contains("kind \"gone\""), "{refused}");
    queue.adds(&["--like", "1", "--kind", "recipe"]).unwrap();
    assert_eq!(queue.kinds_queued(), ["gone", "recipe"]);
}

#[test]
fn plain_wf_adds_a_unit_of_any_kind_and_of_unit_when_none_is_given() {
    let queue = Queue::of_plain_wf();
    queue.adds(&["cake", "--kind", "recpie"]).unwrap();
    queue.adds(&["cake"]).unwrap();
    assert_eq!(queue.kinds_queued(), ["recpie", "unit"]);
}
