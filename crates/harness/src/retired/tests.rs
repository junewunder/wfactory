#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use experiments::{NewRetirement, Retirements, Retires, Scope};
use guides::Guide;
use wf::Run;

use super::*;
use crate::arm::{CURRENT, Catalog, MINIMAL};
use crate::check;
use crate::guide::{Guides, Moment};
use crate::rules::{HeldBy, Rule, Rules};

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
            "rehearse_discard",
            "test",
        ],
    ),
    (
        Kind::Rule,
        &[
            "build-and-clippy-as-jobs",
            "check-at-every-commit",
            "every-tool-may-be-used",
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
    (
        Kind::Guide,
        &[
            "factory-in-a-test",
            "log-schema",
            "machine-first",
            "unit-program",
        ],
    ),
];

type Named = (Kind, String);

const RULES: &[Rule] = &[
    Rule {
        id: "greet",
        sentence: "Greet the reader.",
        held_by: HeldBy::Nothing {
            why: "Made up for these tests.",
        },
    },
    Rule {
        id: "be-brief",
        sentence: "Be brief.",
        held_by: HeldBy::Nothing {
            why: "Made up for these tests.",
        },
    },
];

static GUIDES: LazyLock<Vec<Guide>> = LazyLock::new(|| {
    [
        ("greet", "Greet the reader."),
        ("part", "Part from the reader."),
    ]
    .map(|(name, body)| {
        let text = format!("+++\ncue = \"This may {name}.\"\nwords = [\"{name}\"]\n+++\n{body}");
        Guide::read(Path::new(&format!("guides/{name}.md")), &text).unwrap()
    })
    .into()
});

const FIXTURES: [Retired; 3] = [
    Retired {
        kind: Kind::Job,
        name: "slow",
        replaced_by: Some("the job fast"),
        record: "R-001",
    },
    Retired {
        kind: Kind::Rule,
        name: "be-brief",
        replaced_by: None,
        record: "R-001",
    },
    Retired {
        kind: Kind::Guide,
        name: "greet",
        replaced_by: Some("the rule greet"),
        record: "R-001",
    },
];

fn job(name: &str) -> Run {
    Run {
        name: name.into(),
        command: vec!["true".into()],
        ..Run::from(&check())
    }
}

fn made_up() -> Catalog {
    Catalog {
        jobs: vec![job("fast"), job("slow")],
        rules: Rules::of(RULES),
        guides: Guides::of(&GUIDES, Moment::Never),
        retired: &[],
    }
}

fn names(jobs: &[Run], rules: &Rules, guides: &Guides) -> BTreeSet<Named> {
    let jobs = jobs.iter().map(|job| (Kind::Job, job.name.clone()));
    let rules = rules.iter().map(|rule| (Kind::Rule, rule.id.to_owned()));
    let guides = guides.names().map(|name| (Kind::Guide, name.to_owned()));
    jobs.chain(rules).chain(guides).collect()
}

fn offered(catalog: &Catalog) -> BTreeSet<Named> {
    names(&catalog.jobs, &catalog.rules, &catalog.guides)
}

fn offered_so_far() -> BTreeSet<Named> {
    OFFERED_SO_FAR
        .iter()
        .flat_map(|(kind, names)| names.iter().map(|name| (*kind, (*name).to_owned())))
        .collect()
}

fn recorded(root: &Path) -> BTreeSet<String> {
    Retirements::of_checkout(root)
        .all()
        .unwrap()
        .iter()
        .map(|retired| retired.retirement.id().to_string())
        .collect()
}

fn problems(catalog: &Catalog, pinned: &BTreeSet<Named>, root: &Path) -> Vec<String> {
    let offered = offered(catalog);
    let recorded = recorded(root);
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
    problems.extend(known.difference(pinned).map(|(kind, name)| {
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

fn with_retired(retired: &'static [Retired]) -> Catalog {
    let mut catalog = Catalog {
        retired,
        ..made_up()
    };
    let gone: BTreeSet<_> = retired
        .iter()
        .map(|entry| (entry.kind, entry.name))
        .collect();
    for (kind, name) in gone {
        take_out(&mut catalog, kind, name);
    }
    catalog
}

fn problems_of_made_up(catalog: &Catalog, root: &Path) -> Vec<String> {
    problems(catalog, &offered(&made_up()), root)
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
            rewords: Vec::new(),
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
    let problems = problems(&Catalog::offered(), &offered_so_far(), &root);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn no_arm_offers_a_retired_name_and_a_name_that_asks_for_one_is_refused_with_its_replacement() {
    let catalog = with_retired(&FIXTURES);
    let retired = FIXTURES.map(|entry| (entry.kind, entry.name.to_owned()));
    let current = catalog.named(None).unwrap();
    assert_eq!(current.name, CURRENT);
    let mut left = offered(&made_up());
    left.retain(|named| !retired.contains(named));
    assert_eq!(names(&current.jobs, &current.rules, &current.guides), left);
    let minimal = catalog.named(Some(MINIMAL.into())).unwrap();
    assert!(names(&minimal.jobs, &minimal.rules, &minimal.guides).is_subset(&left));
    for base in [CURRENT, MINIMAL] {
        for (change, says) in [
            (
                "no-job-slow",
                [
                    "the job \"slow\" is retired",
                    "What replaces it: the job fast.",
                ],
            ),
            (
                "no-rule-be-brief",
                ["the rule \"be-brief\" is retired", "Nothing replaces it."],
            ),
            (
                "up-front-greet",
                [
                    "the guide \"greet\" is retired",
                    "What replaces it: the rule greet.",
                ],
            ),
            ("cue-greet", ["the guide \"greet\" is retired", "R-001"]),
            ("edit-greet", ["the guide \"greet\" is retired", "R-001"]),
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
    let other_kind = catalog.named(Some("current+no-rule-greet".into()));
    assert!(other_kind.is_ok(), "A retired guide leaves its rule alone");
}

#[test]
fn a_retired_name_needs_its_record() {
    let catalog = with_retired(&FIXTURES);
    let root = checkout_with_one_retirement();
    assert_eq!(
        problems_of_made_up(&catalog, root.path()),
        Vec::<String>::new()
    );
    let without_records = tempfile::tempdir().unwrap();
    let problems = problems_of_made_up(&catalog, without_records.path());
    assert_eq!(problems.len(), FIXTURES.len());
    assert_one(&problems[..1], &["\"slow\"", "R-001", "experiment retire"]);
}

#[test]
fn a_name_taken_out_with_no_entry_is_told_to_move_to_the_retired_list() {
    let root = tempfile::tempdir().unwrap();
    for (kind, name) in FIXTURES.map(|entry| (entry.kind, entry.name)) {
        let mut catalog = made_up();
        take_out(&mut catalog, kind, name);
        assert_one(
            &problems_of_made_up(&catalog, root.path()),
            &[&format!("the {kind} {name:?}"), "move the name to RETIRED"],
        );
    }
}

#[test]
fn a_new_job_rule_or_guide_cannot_take_a_retired_name() {
    let root = checkout_with_one_retirement();
    let catalog = Catalog {
        retired: &FIXTURES,
        ..made_up()
    };
    let problems = problems_of_made_up(&catalog, root.path());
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
    let mut catalog = made_up();
    catalog.jobs.push(job("bench"));
    assert_one(
        &problems_of_made_up(&catalog, root.path()),
        &["the job \"bench\"", "OFFERED_SO_FAR"],
    );
}

#[test]
fn an_entry_that_is_blank_or_there_twice_is_refused() {
    const SLOW: Retired = FIXTURES[0];
    const BLANK: &[Retired] = &[Retired {
        replaced_by: Some(" "),
        ..SLOW
    }];
    const TWICE: &[Retired] = &[SLOW, SLOW];
    let root = checkout_with_one_retirement();
    for (retired, says) in [(BLANK, "name what replaces it"), (TWICE, "retired twice")] {
        let catalog = with_retired(retired);
        assert_one(
            &problems_of_made_up(&catalog, root.path()),
            &["\"slow\"", says],
        );
    }
}

#[test]
fn a_name_retired_with_its_record_adds_nothing_to_what_is_wrong_with_another() {
    const SLOW: Retired = FIXTURES[0];
    const BE_BRIEF: Retired = FIXTURES[1];
    const NO_RECORD: &[Retired] = &[
        SLOW,
        Retired {
            record: "R-002",
            ..BE_BRIEF
        },
    ];
    let root = checkout_with_one_retirement();
    let slow_retired = || with_retired(&[SLOW]);
    assert_eq!(
        problems_of_made_up(&slow_retired(), root.path()),
        Vec::<String>::new()
    );

    let mut gone = slow_retired();
    take_out(&mut gone, Kind::Rule, "be-brief");
    let mut added = slow_retired();
    added.jobs.push(job("bench"));
    let mut back = with_retired(&[SLOW, BE_BRIEF]);
    back.rules = made_up().rules;
    for (catalog, says) in [
        (gone, ["\"be-brief\"", "move the name to RETIRED"]),
        (added, ["\"bench\"", "OFFERED_SO_FAR"]),
        (back, ["\"be-brief\"", "another name"]),
        (with_retired(NO_RECORD), ["\"be-brief\"", "R-002"]),
    ] {
        assert_one(&problems_of_made_up(&catalog, root.path()), &says);
    }
}
