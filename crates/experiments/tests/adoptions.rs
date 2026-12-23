#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use experiments::{
    Adoptions, Closing, DefaultArm, Id, New, NewAdoption, NewRetirement, Parent, Pinned, Records,
    Relation, Retirements, Retires, Scope,
};

const GUIDANCE: &str = "docs/made-up.md";
const REMINDER: &str = "- Ask \"whose choice?\"\n  before you plan.";

const BY_HAND: &str = r#"id = "A-001"
title = "Made-up reminder in the guidance"
replaces = "nothing: no line said it"
evidence = ["E-001", "E-002"]
reopen_when = "a made-up model asks unprompted"

[[scope]]
path = "docs/made-up.md"
text = """
- Ask "whose choice?"
  before you plan."""

[[scope]]
path = "docs"

[default_arm]
fingerprint_before = "made-up-old"
fingerprint_after = "made-up-new"
"#;

struct Checkout {
    dir: tempfile::TempDir,
}

impl Checkout {
    fn with_two_settled_experiments() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(checkout.dir.path().join("docs")).unwrap();
        checkout.writes(GUIDANCE, &format!("# Made up\n\n{REMINDER}\n"));
        checkout.closes(&checkout.creates("Made-up pilot"), "supported");
        checkout.closes(&checkout.creates("Made-up sign"), "refuted");
        checkout
    }

    fn records(&self) -> Records {
        Records::of_checkout(self.dir.path())
    }

    fn adoptions(&self) -> Adoptions {
        Adoptions::of_checkout(self.dir.path())
    }

    fn writes(&self, path: &str, text: &str) {
        std::fs::write(self.dir.path().join(path), text).unwrap();
    }

    fn creates(&self, name: &str) -> Id {
        self.creates_from(name, None)
    }

    fn creates_related(&self, name: &str, relation: Relation, parent: &str) -> Id {
        let id = parent.parse().unwrap();
        self.creates_from(name, Some(Parent { id, relation }))
    }

    fn reasons(&self) -> Vec<String> {
        let all = self.adoptions().all().unwrap();
        assert_eq!(all.len(), 1);
        all[0].due.iter().map(ToString::to_string).collect()
    }

    fn creates_from(&self, name: &str, parent: Option<Parent>) -> Id {
        self.records()
            .create(&New {
                name: String::from(name),
                question: String::from("Does it help?"),
                goal: "#12".parse().unwrap(),
                parent,
                targets: None,
            })
            .unwrap()
            .id()
    }

    fn closes(&self, id: &Id, outcome: &str) {
        self.records()
            .close(
                *id,
                &Closing {
                    outcome: String::from(outcome),
                    learned: vec![String::from("it was read")],
                    uncertain: String::from("nothing"),
                    next: String::from("nothing"),
                },
                &[],
            )
            .unwrap();
    }

    fn writes_adoption(&self, id: &str, text: &str) -> PathBuf {
        let path = self.adoptions().path(id.parse().unwrap());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn problems(&self) -> Vec<String> {
        self.adoptions()
            .all()
            .err()
            .map(|problems| problems.0.iter().map(ToString::to_string).collect())
            .unwrap_or_default()
    }

    #[track_caller]
    fn refuses_file(&self, text: &str, says: &[&str]) {
        self.writes_adoption("A-001", text);
        let problems = self.problems();
        assert_eq!(problems.len(), 1, "{problems:#?}");
        for part in [&["experiments/adoptions/A-001.toml"], says].concat() {
            assert!(problems[0].contains(part), "{part}: {}", problems[0]);
        }
    }

    #[track_caller]
    fn refuses(&self, new: &NewAdoption, says: &[&str]) {
        let refused = self.adoptions().adopt(new).unwrap_err().to_string();
        for part in [&["wrote no adoption"], says].concat() {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        assert!(!self.dir.path().join("experiments/adoptions").exists());
    }
}

fn adoption() -> NewAdoption {
    NewAdoption {
        title: String::from("Made-up reminder in the guidance"),
        scope: vec![
            Scope {
                path: String::from(GUIDANCE),
                text: Some(String::from(REMINDER)),
            },
            Scope {
                path: String::from("docs"),
                text: None,
            },
        ],
        replaces: String::from("nothing: no line said it"),
        evidence: vec!["E-001".parse().unwrap(), "E-002".parse().unwrap()],
        reopen_when: String::from("a made-up model asks unprompted"),
        issue: None,
        rewords: Vec::new(),
        default_arm: Some(DefaultArm {
            fingerprint_before: String::from("made-up-old"),
            fingerprint_after: String::from("made-up-new"),
        }),
    }
}

fn edited(from: &str, to: &str) -> String {
    assert!(BY_HAND.contains(from), "{from}");
    BY_HAND.replace(from, to)
}

#[test]
fn an_adoption_is_a_file_of_its_own_and_leaves_both_experiments_it_cites_as_they_were() {
    let checkout = Checkout::with_two_settled_experiments();
    let files = || {
        ["E-001", "E-002"]
            .map(|id| std::fs::read(checkout.records().path(id.parse().unwrap())).unwrap())
    };
    let before = files();
    let adopted = checkout.adoptions().adopt(&adoption()).unwrap();
    assert_eq!(files(), before);
    assert_eq!(
        adopted.adoption.titled(),
        "Made-up reminder in the guidance (A-001)"
    );
    let cited: Vec<_> = adopted.evidence.iter().map(|it| it.title()).collect();
    assert_eq!(cited, ["Made-up pilot (E-001)", "Made-up sign (E-002)"]);
    assert_eq!(checkout.adoptions().all().unwrap(), [adopted]);
}

#[test]
fn a_file_written_by_hand_reads_as_the_one_adopt_writes() {
    let checkout = Checkout::with_two_settled_experiments();
    let adopted = checkout.adoptions().adopt(&adoption()).unwrap();
    checkout.writes_adoption("A-001", BY_HAND);
    assert_eq!(checkout.adoptions().all().unwrap(), [adopted]);
}

#[test]
fn adoptions_are_numbered_from_one_and_a_new_one_follows_the_highest() {
    let checkout = Checkout::with_two_settled_experiments();
    for id in ["A-001", "A-002", "A-003"] {
        let adopted = checkout.adoptions().adopt(&adoption()).unwrap();
        assert_eq!(adopted.adoption.id().to_string(), id);
    }
    std::fs::remove_file(checkout.adoptions().path("A-002".parse().unwrap())).unwrap();
    let problems = checkout.problems();
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert!(
        problems[0].contains("A-002.toml is missing while A-003 exists: ids run from A-001"),
        "{}",
        problems[0]
    );
    assert!(!problems[0].contains("abandoned"), "{}", problems[0]);
}

#[test]
fn new_ones_adopted_at_once_each_get_an_id_of_their_own() {
    let checkout = Checkout::with_two_settled_experiments();
    let mut ids: Vec<String> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| checkout.adoptions().adopt(&adoption()).unwrap()))
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap().adoption.id().to_string())
            .collect()
    });
    ids.sort();
    let expected: Vec<String> = (1..=8).map(|number| format!("A-{number:03}")).collect();
    assert_eq!(ids, expected);
}

#[test]
fn only_an_experiment_closed_as_supported_or_refuted_is_evidence() {
    for (status, says) in [
        ("open", "Made-up third (E-003), which is open"),
        ("running", "Made-up third (E-003), which is running"),
        (
            "inconclusive",
            "Made-up third (E-003), which is closed as inconclusive",
        ),
        (
            "abandoned",
            "Made-up third (E-003), which is closed as abandoned",
        ),
    ] {
        let checkout = Checkout::with_two_settled_experiments();
        let third = checkout.creates("Made-up third");
        match status {
            "open" => {}
            "running" => {
                let design = experiments::Design {
                    baseline: Some(String::from("no reminder")),
                    change: Some(String::from("one sentence")),
                    session_budget: Some(12),
                    stop_rule: Some(String::from("after two failures")),
                    ..experiments::Design::default()
                };
                checkout.records().start(third, design).unwrap();
            }
            outcome => checkout.closes(&third, outcome),
        }
        let mut new = adoption();
        new.evidence.push(third);
        checkout.refuses(&new, &[says, "cite others"]);
        checkout.refuses_file(&edited("\"E-002\"]", "\"E-003\"]"), &[says, "cite others"]);
    }
}

#[test]
fn an_adoption_stands_when_its_evidence_is_reopened_but_a_new_one_cannot_rest_on_it() {
    let checkout = Checkout::with_two_settled_experiments();
    let id: Id = "E-001".parse().unwrap();
    checkout.adoptions().adopt(&adoption()).unwrap();
    checkout
        .records()
        .reopen(id, "a made-up model ignored it")
        .unwrap();
    let stands_but_no_new_one = |says: &str| {
        assert_eq!(checkout.problems(), [""; 0]);
        let refused = checkout.adoptions().adopt(&adoption()).unwrap_err();
        assert!(refused.to_string().contains(says), "{says}: {refused}");
    };
    stands_but_no_new_one("Made-up pilot (E-001), which is open");
    checkout.closes(&id, "inconclusive");
    stands_but_no_new_one("Made-up pilot (E-001), which is closed as inconclusive");
}

#[test]
fn evidence_whose_earlier_closing_settled_nothing_is_still_refused() {
    let checkout = Checkout::with_two_settled_experiments();
    let third = checkout.creates("Made-up third");
    checkout.closes(&third, "inconclusive");
    checkout
        .records()
        .reopen(third, "a made-up case was missed")
        .unwrap();
    checkout.refuses_file(
        &edited("\"E-002\"]", "\"E-003\"]"),
        &["Made-up third (E-003), which is open"],
    );
}

#[test]
fn evidence_must_exist_but_one_that_does_not_parse_is_only_reported_as_that() {
    let checkout = Checkout::with_two_settled_experiments();
    let mut new = adoption();
    new.evidence.push("E-009".parse().unwrap());
    let says = ["evidence E-009, which does not exist", "experiment list"];
    checkout.refuses(&new, &says);
    checkout.refuses_file(&edited("\"E-002\"]", "\"E-009\"]"), &says);

    checkout.writes_adoption("A-001", BY_HAND);
    checkout.writes("experiments/E-002.toml", "id = ");
    let problems = checkout.problems();
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert!(problems[0].contains("E-002.toml is not an experiment record"));
}

#[test]
fn every_field_but_the_default_arm_is_required() {
    let checkout = Checkout::with_two_settled_experiments();
    for key in ["title", "replaces", "evidence", "reopen_when"] {
        let without: String = BY_HAND
            .lines()
            .filter(|line| !line.starts_with(&format!("{key} = ")))
            .map(|line| format!("{line}\n"))
            .collect();
        checkout.refuses_file(
            &without,
            &[&format!("missing field `{key}`"), "adding a key"],
        );
    }
    let without_scope = BY_HAND.split("[[scope]]").next().unwrap();
    checkout.refuses_file(without_scope, &["missing field `scope`"]);
    checkout.refuses_file(
        &edited("fingerprint_after = \"made-up-new\"\n", ""),
        &["missing field `fingerprint_after`"],
    );
    checkout.writes_adoption("A-001", BY_HAND.split("[default_arm]").next().unwrap());
    assert_eq!(checkout.problems(), [""; 0]);
}

#[test]
fn a_blank_or_empty_field_is_as_good_as_missing() {
    type Blanks = fn(&mut NewAdoption);
    let blanks: [(&str, Blanks); 8] = [
        ("title", |new| new.title = String::from(" ")),
        ("replaces", |new| new.replaces.clear()),
        ("evidence", |new| new.evidence.clear()),
        ("reopen_when", |new| new.reopen_when = String::from("\n")),
        ("scope", |new| new.scope.clear()),
        ("scope", |new| new.scope[1].path.clear()),
        ("scope text", |new| new.scope[0].text = Some(String::new())),
        ("default_arm.fingerprint_after", |new| {
            new.default_arm.as_mut().unwrap().fingerprint_after.clear();
        }),
    ];
    let checkout = Checkout::with_two_settled_experiments();
    for (field, blank) in blanks {
        let mut new = adoption();
        blank(&mut new);
        checkout.refuses(&new, &[&format!("does not say its {field}:")]);
    }
    checkout.refuses_file(
        &edited("\"a made-up model asks unprompted\"", "\" \""),
        &["does not say its reopen_when:", "write what is missing"],
    );
}

#[test]
fn a_scope_is_a_path_of_the_repo_that_exists_and_holds_the_text_exactly() {
    let checkout = Checkout::with_two_settled_experiments();
    for (path, text, says) in [
        ("docs/gone.md", None, "docs/gone.md, which does not exist"),
        ("../made-up.md", None, "no path from the repo's root"),
        ("/made/up.md", None, "no path from the repo's root"),
        ("./docs", None, "no path from the repo's root"),
        ("docs", Some("Ask"), "docs, which cannot be read"),
        (
            GUIDANCE,
            Some("before you act"),
            "a text that docs/made-up.md does not contain",
        ),
        (
            GUIDANCE,
            Some("- Ask \"whose choice?\" before you plan."),
            "copy it exactly",
        ),
    ] {
        let mut new = adoption();
        new.scope.push(Scope {
            path: String::from(path),
            text: text.map(String::from),
        });
        checkout.refuses(&new, &[says]);
    }
}

#[test]
fn a_text_that_leaves_its_file_after_the_adoption_is_refused() {
    let checkout = Checkout::with_two_settled_experiments();
    checkout.adoptions().adopt(&adoption()).unwrap();
    checkout.writes(GUIDANCE, "# Made up\n");
    let problems = checkout.problems();
    assert_eq!(problems.len(), 1, "{problems:#?}");
    for part in ["A-001.toml", GUIDANCE, "does not contain"] {
        assert!(problems[0].contains(part), "{part}: {}", problems[0]);
    }
}

#[test]
fn a_text_from_a_file_may_name_a_path_the_adoptions_own_words_may_not() {
    let checkout = Checkout::with_two_settled_experiments();
    checkout.writes(GUIDANCE, "Write logs to /made/up.log.");
    let mut new = adoption();
    new.scope[0].text = Some(String::from("Write logs to /made/up.log."));
    let mut worded = new.clone();
    worded.reopen_when = String::from("/made/up.log is gone");
    checkout.refuses(&worded, &["outside the repo in reopen_when"]);
    checkout.adoptions().adopt(&new).unwrap();
}

#[test]
fn a_title_of_one_line_short_texts_and_two_different_arms_are_asked_for() {
    type Spoils = fn(&mut NewAdoption);
    let words = |count: usize| vec!["word"; count].join(" ");
    let checkout = Checkout::with_two_settled_experiments();
    checkout.writes(GUIDANCE, &format!("{REMINDER}\n{}", words(121)));
    let spoiled: [(&str, Spoils); 4] = [
        ("title that spans lines", |new| {
            new.title = String::from("Two\nlines");
        }),
        ("the arm did not change", |new| {
            let arm = new.default_arm.as_mut().unwrap();
            arm.fingerprint_after = format!("{} ", arm.fingerprint_before);
        }),
        ("words in replaces, over the 60", |new| {
            new.replaces = vec!["word"; 61].join(" ");
        }),
        ("121 words of text from docs/made-up.md", |new| {
            new.scope[0].text = Some(vec!["word"; 121].join(" "));
        }),
    ];
    for (says, spoil) in spoiled {
        let mut new = adoption();
        spoil(&mut new);
        checkout.refuses(&new, &[says]);
    }
}

#[test]
fn problems_of_experiments_and_adoptions_are_reported_together() {
    let checkout = Checkout::with_two_settled_experiments();
    checkout.writes("experiments/E-004.toml", "id = ");
    checkout.writes_adoption("A-001", &edited("\"A-001\"", "\"A-002\""));
    checkout.writes_adoption("A-003", &edited("path = \"docs\"\n", "path = \"gone\"\n"));
    checkout.writes("experiments/adoptions/reminder.toml", "");
    let problems = checkout.problems().join("\n");
    for part in [
        "E-004.toml is not an experiment record",
        "E-003.toml is missing",
        "A-001.toml says its id is A-002",
        "A-002.toml is missing",
        "A-003.toml has the scope gone",
        "A-003.toml says its id is A-001",
        "reminder.toml is named for no adoption",
    ] {
        assert!(problems.contains(part), "{part}: {problems}");
    }
}

fn resting_on_an_issue(paths: &[&str]) -> NewAdoption {
    NewAdoption {
        scope: paths
            .iter()
            .map(|path| Scope {
                path: String::from(*path),
                text: None,
            })
            .collect(),
        evidence: Vec::new(),
        issue: Some("#12".parse().unwrap()),
        default_arm: None,
        ..adoption()
    }
}

#[test]
fn an_issue_alone_is_evidence_for_the_pinned_texts_and_for_nothing_else() {
    let checkout = Checkout::with_two_settled_experiments();
    let rules = Pinned::GroundRules.path();
    let agents = Pinned::AgentsMd.path();
    std::fs::create_dir_all(checkout.dir.path().join("crates/harness/src")).unwrap();
    checkout.writes(rules, "made up\n");
    checkout.writes(agents, "made up\n");
    for other in [GUIDANCE, "docs", "crates/harness/src"] {
        let says = [
            &format!("rests on an issue alone and has {other} in its scope"),
            "cite an experiment closed as supported or refuted",
        ];
        checkout.refuses(&resting_on_an_issue(&[agents, other]), &says);
    }

    let mut both = resting_on_an_issue(&[rules, agents]);
    both.rewords = vec!["agents-md=made-up-old..made-up-new".parse().unwrap()];
    let adopted = checkout.adoptions().adopt(&both).unwrap();
    let mut with_an_experiment = resting_on_an_issue(&[GUIDANCE]);
    with_an_experiment.evidence = vec!["E-001".parse().unwrap()];
    let second = checkout.adoptions().adopt(&with_an_experiment).unwrap();
    assert_eq!(checkout.adoptions().all().unwrap(), [adopted, second]);

    let path = checkout.adoptions().path("A-001".parse().unwrap());
    let widened = std::fs::read_to_string(path)
        .unwrap()
        .replace("path = \"AGENTS.md\"", "path = \"docs\"");
    checkout.refuses_file(&widened, &["has docs in its scope"]);
}

#[test]
fn a_rewording_names_a_pinned_text_and_two_fingerprints() {
    let checkout = Checkout::with_two_settled_experiments();
    let reworded = |text: &str, after: &str| {
        format!(
            "{BY_HAND}\n[[rewords]]\ntext = \"{text}\"\nfingerprint_before = \"made-up-old\"\nfingerprint_after = \"{after}\"\n"
        )
    };
    checkout.refuses_file(
        &reworded("made-up", "made-up-new"),
        &["ground-rules", "agents-md"],
    );
    checkout.refuses_file(
        &reworded("agents-md", " "),
        &["does not say its rewords fingerprints"],
    );
    checkout.refuses_file(
        &reworded("agents-md", "made up"),
        &["2 words in rewords.fingerprint_after, over the 1"],
    );
}

#[test]
fn only_a_contradicting_experiment_closed_as_supported_makes_an_adoption_due() {
    for outcome in ["supported", "refuted", "inconclusive", "abandoned"] {
        let checkout = Checkout::with_two_settled_experiments();
        checkout.adoptions().adopt(&adoption()).unwrap();
        let file = checkout.adoptions().path("A-001".parse().unwrap());
        let before = std::fs::read(&file).unwrap();
        let third = checkout.creates_related("Made-up third", Relation::Contradicts, "E-001");
        assert_eq!(checkout.reasons(), [""; 0], "open");
        checkout.closes(&third, outcome);
        let expected: &[&str] = if outcome == "supported" {
            &[
                "Made-up pilot (E-001) is contradicted by Made-up third (E-003), which is closed as supported",
            ]
        } else {
            &[]
        };
        assert_eq!(checkout.reasons(), expected, "{outcome}");
        assert_eq!(std::fs::read(&file).unwrap(), before);
        checkout.records().reopen(third, "it was misread").unwrap();
        assert_eq!(checkout.reasons(), [""; 0], "{outcome}, then reopened");
    }
}

#[test]
fn a_supported_experiment_of_another_relation_or_another_parent_makes_nothing_due() {
    let checkout = Checkout::with_two_settled_experiments();
    let unrelated = checkout.creates("Made-up third");
    checkout.closes(&unrelated, "supported");
    checkout.adoptions().adopt(&adoption()).unwrap();
    for (name, relation, parent) in [
        ("Made-up fourth", Relation::Extends, "E-001"),
        ("Made-up fifth", Relation::Reproduces, "E-001"),
        ("Made-up sixth", Relation::Contradicts, "E-003"),
    ] {
        let id = checkout.creates_related(name, relation, parent);
        checkout.closes(&id, "supported");
        assert_eq!(checkout.reasons(), [""; 0], "{name}");
    }
}

#[test]
fn evidence_that_is_open_again_or_replaced_makes_an_adoption_due_with_every_reason() {
    let checkout = Checkout::with_two_settled_experiments();
    checkout.adoptions().adopt(&adoption()).unwrap();
    let first: Id = "E-001".parse().unwrap();
    checkout.records().reopen(first, "it wore off").unwrap();
    let reopened = "Made-up pilot (E-001) is no longer closed: it is open";
    assert_eq!(checkout.reasons(), [reopened]);
    checkout.creates_related("Made-up third", Relation::Replaces, "E-002");
    let replaced = "Made-up sign (E-002) is replaced by Made-up third (E-003)";
    assert_eq!(checkout.reasons(), [reopened, replaced]);
    checkout.closes(&first, "supported");
    assert_eq!(checkout.reasons(), [replaced]);
}

#[test]
fn a_retired_adoption_is_never_due() {
    let checkout = Checkout::with_two_settled_experiments();
    checkout.adoptions().adopt(&adoption()).unwrap();
    checkout
        .records()
        .reopen("E-001".parse().unwrap(), "it wore off")
        .unwrap();
    assert_eq!(checkout.reasons().len(), 1);
    checkout.writes(GUIDANCE, "# Made up\n");
    Retirements::of_checkout(checkout.dir.path())
        .retire(&NewRetirement {
            title: String::from("Made-up reminder is not needed"),
            retires: Retires::Adoption("A-001".parse().unwrap()),
            evidence: Vec::new(),
            rewords: Vec::new(),
            observed: Some(String::from("it wore off")),
            return_when: String::from("a made-up session forgets to ask"),
        })
        .unwrap();
    assert_eq!(checkout.reasons(), [""; 0]);
}

#[test]
fn what_rests_on_an_experiment_is_found_even_while_its_text_has_left_the_file() {
    let checkout = Checkout::with_two_settled_experiments();
    let third = checkout.creates("Made-up third");
    let adopted = checkout.adoptions().adopt(&adoption()).unwrap();
    checkout.writes(GUIDANCE, "# Made up\n");
    assert_eq!(checkout.problems().len(), 1);
    let resting_on = |id| checkout.adoptions().resting_on(id).unwrap();
    assert_eq!(resting_on("E-002".parse().unwrap()), [adopted]);
    assert_eq!(resting_on(third), []);
    checkout.writes_adoption("A-001", "id = ");
    let refused = checkout.adoptions().resting_on(third).unwrap_err();
    assert!(refused.to_string().contains("A-001.toml"), "{refused}");
}
