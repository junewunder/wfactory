#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::Path;

use experiments::{NewRetirement, Retirements, Retires, Scope};

use super::*;
use crate::arm::{CURRENT, Catalog, MINIMAL};

const LIST: &str = "RETIRED in crates/harness/src/retired.rs";
const PINNED: &str = "OFFERED_SO_FAR in crates/harness/src/retired/tests.rs";

const OFFERED_SO_FAR: &[(Kind, &[&str])] = &[
    (
        Kind::Job,
        &[
            "build",
            "clippy",
            "land_fifty",
            "land_ten",
            "land_thirty",
            "test",
        ],
    ),
    (
        Kind::Rule,
        &[
            "build-and-clippy-as-jobs",
            "check-at-every-commit",
            "format-before-the-gate",
            "job-by-id",
            "machine-first",
            "no-job-may-use-the-shell",
            "read-agents-md",
            "test-file-as-a-job",
            "wf-pushes-and-merges",
            "wf-waits-for-room",
            "whole-suite-never-in-the-shell",
        ],
    ),
    (Kind::Guide, &["machine-first"]),
];

const FIXTURES: [Retired; 3] = [
    Retired {
        kind: Kind::Job,
        name: "build",
        replaced_by: Some("the job clippy"),
        record: "R-001",
    },
    Retired {
        kind: Kind::Rule,
        name: "job-by-id",
        replaced_by: None,
        record: "R-001",
    },
    Retired {
        kind: Kind::Guide,
        name: "machine-first",
        replaced_by: Some("the gate's machine first step"),
        record: "R-001",
    },
];

fn offered(catalog: &Catalog) -> BTreeSet<(Kind, String)> {
    let jobs = catalog.jobs.iter().map(|job| (Kind::Job, job.name.clone()));
    let rules = catalog
        .rules
        .iter()
        .map(|rule| (Kind::Rule, rule.id.to_owned()));
    let guides = catalog
        .guides
        .names()
        .map(|name| (Kind::Guide, name.to_owned()));
    jobs.chain(rules).chain(guides).collect()
}

fn recorded(root: &Path) -> BTreeSet<String> {
    Retirements::of_checkout(root)
        .all()
        .unwrap()
        .iter()
        .map(|retired| retired.retirement.id().to_string())
        .collect()
}

fn problems(catalog: &Catalog, root: &Path) -> Vec<String> {
    let offered = offered(catalog);
    let recorded = recorded(root);
    let pinned: BTreeSet<(Kind, String)> = OFFERED_SO_FAR
        .iter()
        .flat_map(|(kind, names)| names.iter().map(|name| (*kind, (*name).to_owned())))
        .collect();
    let mut problems = Vec::new();
    let mut retired = BTreeSet::new();
    for entry in catalog.retired {
        let Retired {
            kind,
            name,
            replaced_by,
            record,
        } = entry;
        let named = (*kind, (*name).to_owned());
        if offered.contains(&named) {
            problems.push(format!(
                "the {kind} {name:?} is offered, but {record} retired that name: give a new {kind} another name. If the old one is back, delete the record {record} and its entry in {LIST}"
            ));
        }
        if !recorded.contains(*record) {
            problems.push(format!(
                "the {kind} {name:?} is retired by {record}, which experiments/retirements does not hold: write the record with experiment retire and give its id, or put the {kind} back in its own list"
            ));
        }
        if replaced_by.is_some_and(|words| words.trim().is_empty()) {
            problems.push(format!(
                "the {kind} {name:?} is replaced by a blank: name what replaces it, or write None"
            ));
        }
        if !retired.insert(named) {
            problems.push(format!(
                "the {kind} {name:?} is retired twice: keep one entry in {LIST}"
            ));
        }
    }
    let known: BTreeSet<_> = offered.union(&retired).cloned().collect();
    problems.extend(pinned.difference(&known).map(|(kind, name)| {
        format!(
            "the {kind} {name:?} was offered and is gone without a reason: move the name to {LIST}, with what replaces it and the id of the record experiment retire writes"
        )
    }));
    problems.extend(known.difference(&pinned).map(|(kind, name)| {
        format!(
            "the {kind} {name:?} is not in {PINNED}: add it, or its removal would go unseen. If it is only in {LIST}, spell it as it was offered"
        )
    }));
    problems
}

fn take_out(catalog: &mut Catalog, kind: Kind, name: &str) {
    let before = offered(catalog).len();
    match kind {
        Kind::Job => catalog.jobs.retain(|job| job.name != name),
        Kind::Rule => {
            catalog.rules.take_away(name);
        }
        Kind::Guide => catalog.guides.take_away(name),
    }
    assert_eq!(offered(catalog).len() + 1, before, "{kind} {name}");
}

fn with_fixtures_retired() -> Catalog {
    let mut catalog = Catalog {
        retired: &FIXTURES,
        ..Catalog::offered()
    };
    for Retired { kind, name, .. } in &FIXTURES {
        take_out(&mut catalog, *kind, name);
    }
    catalog
}

fn checkout_with_one_retirement() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let retired = Retirements::of_checkout(root.path())
        .retire(&NewRetirement {
            title: "Made-up things".into(),
            retires: Retires::Scope(Scope {
                path: "made-up.rs".into(),
                text: None,
            }),
            evidence: Vec::new(),
            observed: Some("Nobody used them.".into()),
            return_when: "They are missed.".into(),
        })
        .unwrap();
    assert_eq!(retired.retirement.id().to_string(), "R-001");
    root
}

fn assert_one(problems: &[String], says: &[&str]) {
    assert!(
        matches!(problems, [problem] if says.iter().all(|part| problem.contains(part))),
        "expected one problem that says {says:?}, got {problems:#?}"
    );
}

#[test]
fn every_name_offered_so_far_is_offered_or_retired_by_a_tracked_record() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let problems = problems(&Catalog::offered(), &root);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn no_arm_offers_a_retired_name_and_a_name_that_asks_for_one_is_refused_with_its_replacement() {
    let catalog = with_fixtures_retired();
    let current = catalog.named(None).unwrap();
    assert_eq!(current.name, CURRENT);
    let jobs: Vec<&str> = current.jobs.iter().map(|job| job.name.as_str()).collect();
    assert_eq!(
        jobs,
        ["test", "clippy", "land_fifty", "land_ten", "land_thirty"]
    );
    assert!(
        !current
            .rules
            .text()
            .contains("Pass the returned id to job.")
    );
    assert_eq!(current.guides.names().count(), 0);
    for base in [CURRENT, MINIMAL] {
        for (change, says) in [
            (
                "no-job-build",
                [
                    "the job \"build\" is retired",
                    "What replaces it: the job clippy.",
                ],
            ),
            (
                "no-rule-job-by-id",
                ["the rule \"job-by-id\" is retired", "Nothing replaces it."],
            ),
            (
                "up-front-machine-first",
                [
                    "the guide \"machine-first\" is retired",
                    "What replaces it: the gate's machine first step.",
                ],
            ),
            (
                "cue-machine-first",
                ["the guide \"machine-first\" is retired", "R-001"],
            ),
            (
                "edit-machine-first",
                ["the guide \"machine-first\" is retired", "R-001"],
            ),
        ] {
            let name = format!("{base}+{change}");
            let refused = catalog.named(Some(name.clone())).unwrap_err().to_string();
            for part in says {
                assert!(
                    refused.contains(part),
                    "{name} is refused with {refused:?}, not {part:?}"
                );
            }
        }
    }
    let other_kind = catalog.named(Some("current+no-rule-machine-first".into()));
    assert!(other_kind.is_ok(), "A retired guide leaves its rule alone");
}

#[test]
fn a_retired_name_needs_its_record() {
    let catalog = with_fixtures_retired();
    let root = checkout_with_one_retirement();
    assert_eq!(problems(&catalog, root.path()), Vec::<String>::new());
    let without_records = tempfile::tempdir().unwrap();
    let problems = problems(&catalog, without_records.path());
    assert_eq!(problems.len(), FIXTURES.len());
    assert_one(&problems[..1], &["\"build\"", "R-001", "experiment retire"]);
}

#[test]
fn a_name_taken_out_with_no_entry_is_told_to_move_to_the_retired_list() {
    let root = tempfile::tempdir().unwrap();
    for (kind, name) in FIXTURES.map(|entry| (entry.kind, entry.name)) {
        let mut catalog = Catalog::offered();
        take_out(&mut catalog, kind, name);
        assert_one(
            &problems(&catalog, root.path()),
            &[&format!("the {kind} {name:?}"), "move the name to RETIRED"],
        );
    }
}

#[test]
fn a_new_job_rule_or_guide_cannot_take_a_retired_name() {
    let root = checkout_with_one_retirement();
    let catalog = Catalog {
        retired: &FIXTURES,
        ..Catalog::offered()
    };
    let problems = problems(&catalog, root.path());
    assert_eq!(problems.len(), FIXTURES.len());
    for (problem, entry) in problems.iter().zip(&FIXTURES) {
        assert_one(
            std::slice::from_ref(problem),
            &[
                &format!("{:?}", entry.name),
                "another name",
                "delete the record R-001",
            ],
        );
    }
}

#[test]
fn a_new_name_is_pinned_from_the_day_it_is_offered() {
    let root = tempfile::tempdir().unwrap();
    let mut catalog = Catalog::offered();
    let mut added = catalog.jobs[0].clone();
    added.name = "bench".into();
    catalog.jobs.push(added);
    assert_one(
        &problems(&catalog, root.path()),
        &["the job \"bench\"", "OFFERED_SO_FAR"],
    );
}

#[test]
fn an_entry_that_is_blank_or_there_twice_is_refused() {
    const BUILD: Retired = FIXTURES[0];
    const BLANK: &[Retired] = &[Retired {
        replaced_by: Some(" "),
        ..BUILD
    }];
    const TWICE: &[Retired] = &[BUILD, BUILD];
    let root = checkout_with_one_retirement();
    for (retired, says) in [(BLANK, "name what replaces it"), (TWICE, "retired twice")] {
        let mut catalog = Catalog {
            retired,
            ..Catalog::offered()
        };
        take_out(&mut catalog, Kind::Job, "build");
        assert_one(&problems(&catalog, root.path()), &["\"build\"", says]);
    }
}
