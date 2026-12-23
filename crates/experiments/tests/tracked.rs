#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use experiments::{Id, New, Outcome, Parent, Record, Records, Relation, State};

const IDS_GIVEN_OUT_BEFORE_THERE_WERE_RECORDS: [&str; 3] = ["E-001", "E-002", "E-003"];

fn id(text: &str) -> Id {
    text.parse().unwrap()
}

fn tracked() -> Records {
    Records::of_checkout(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

fn backfilled() -> Vec<Record> {
    let ids = IDS_GIVEN_OUT_BEFORE_THERE_WERE_RECORDS.map(id);
    let mut records = tracked().all().unwrap();
    records.retain(|record| ids.contains(&record.id()));
    records
}

#[test]
fn the_experiments_that_had_ids_before_records_are_tracked_as_they_ended() {
    let records = backfilled();
    let found: Vec<_> = records
        .iter()
        .map(|record| {
            (
                record.id(),
                record.name.as_str(),
                record.status(),
                record.outcome,
                record.parent.clone(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                id("E-001"),
                "issue comprehension pilot",
                State::Closed,
                Some(Outcome::Refuted),
                None,
            ),
            (
                id("E-002"),
                "owner decision pilot",
                State::Closed,
                Some(Outcome::Supported),
                None,
            ),
            (
                id("E-003"),
                "reminder before an owner decision",
                State::Open,
                None,
                Some(Parent {
                    id: id("E-002"),
                    relation: Relation::Extends,
                }),
            ),
        ]
    );
}

#[test]
fn the_first_new_experiment_after_the_backfill_is_the_fourth() {
    let checkout = tempfile::tempdir().unwrap();
    let copies = Records::of_checkout(checkout.path());
    std::fs::create_dir(checkout.path().join(experiments::DIRECTORY)).unwrap();
    for record in backfilled() {
        std::fs::copy(tracked().path(record.id()), copies.path(record.id())).unwrap();
    }
    let created = copies
        .create(&New {
            name: String::from("made-up follow-up"),
            question: String::from("Does it help?"),
            goal: "#12".parse().unwrap(),
            parent: None,
            targets: None,
        })
        .unwrap();
    assert_eq!(created.id(), id("E-004"));
}
