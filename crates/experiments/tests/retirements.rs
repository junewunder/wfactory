#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use experiments::{
    Adoptions, Closing, Error, Id, New, NewAdoption, NewRetirement, Records, Retirements, Retires,
    Scope,
};

const GUIDANCE: &str = "docs/made-up.md";
const REMINDER: &str = "- Ask \"whose choice?\"\n  before you plan.";
const TOOL: &str = "tools/made-up.sh";
const RETURN_WHEN: &str = "a made-up model forgets to ask";

struct Checkout {
    dir: tempfile::TempDir,
}

impl Checkout {
    fn with_guidance_and_a_tool() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
        };
        for directory in ["docs", "tools"] {
            std::fs::create_dir(checkout.dir.path().join(directory)).unwrap();
        }
        checkout.writes(GUIDANCE, &format!("# Made up\n\n{REMINDER}\n"));
        checkout.writes(TOOL, "made up\n");
        checkout.creates("Made-up pilot", "supported");
        checkout
    }

    fn records(&self) -> Records {
        Records::of_checkout(self.dir.path())
    }

    fn adoptions(&self) -> Adoptions {
        Adoptions::of_checkout(self.dir.path())
    }

    fn retirements(&self) -> Retirements {
        Retirements::of_checkout(self.dir.path())
    }

    fn writes(&self, path: &str, text: &str) {
        std::fs::write(self.dir.path().join(path), text).unwrap();
    }

    fn deletes(&self, path: &str) {
        std::fs::remove_file(self.dir.path().join(path)).unwrap();
    }

    fn takes_the_reminder_out(&self) {
        self.writes(GUIDANCE, "# Made up\n");
    }

    fn creates(&self, name: &str, outcome: &str) -> Id {
        let id = self
            .records()
            .create(&New {
                name: String::from(name),
                question: String::from("Does it help?"),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            })
            .unwrap()
            .id();
        let closing = Closing {
            outcome: String::from(outcome),
            learned: vec![String::from("it was read")],
            uncertain: String::from("nothing"),
            next: String::from("nothing"),
        };
        self.records().close(id, &closing, &[]).unwrap();
        id
    }

    fn adopts(&self) -> String {
        let adopted = self.adoptions().adopt(&NewAdoption {
            title: String::from("Made-up reminder"),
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
            replaces: String::from("nothing"),
            evidence: vec!["E-001".parse().unwrap()],
            reopen_when: String::from("a made-up model asks unprompted"),
            issue: None,
            rewords: Vec::new(),
            default_arm: None,
        });
        adopted.unwrap().adoption.id().to_string()
    }

    fn writes_retirement(&self, id: &str, text: &str) -> PathBuf {
        let path = self.retirements().path(id.parse().unwrap());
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
    fn has_one_problem(&self, says: &[&str]) {
        let problems = self.problems();
        assert_eq!(problems.len(), 1, "{problems:#?}");
        for part in says {
            assert!(problems[0].contains(part), "{part}: {}", problems[0]);
        }
    }

    #[track_caller]
    fn refuses(&self, new: &NewRetirement, says: &[&str]) {
        let refused = self.retirements().retire(new).unwrap_err();
        assert!(matches!(refused, Error::Unretired(_)), "{refused}");
        let refused = refused.to_string();
        for part in [&["wrote no retirement"], says].concat() {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        assert!(!self.dir.path().join("experiments/retirements").exists());
    }
}

fn retirement(retires: Retires) -> NewRetirement {
    NewRetirement {
        title: String::from("Made-up removal"),
        retires,
        evidence: vec!["E-001".parse().unwrap()],
        observed: Some(String::from("no made-up session used it")),
        return_when: String::from(RETURN_WHEN),
        rewords: Vec::new(),
    }
}

fn of_the_tool() -> NewRetirement {
    retirement(Retires::Scope(Scope {
        path: String::from(TOOL),
        text: None,
    }))
}

fn of_the_reminder() -> NewRetirement {
    retirement(Retires::Scope(Scope {
        path: String::from(GUIDANCE),
        text: Some(String::from(REMINDER)),
    }))
}

fn of_the_adoption() -> NewRetirement {
    retirement(Retires::Adoption("A-001".parse().unwrap()))
}

#[test]
fn a_path_is_retired_once_it_is_gone_and_refused_when_it_comes_back() {
    let checkout = Checkout::with_guidance_and_a_tool();
    checkout.refuses(&of_the_tool(), &[TOOL, "still exists: delete it"]);
    checkout.deletes(TOOL);
    let retired = checkout.retirements().retire(&of_the_tool()).unwrap();
    assert_eq!(retired.retirement.titled(), "Made-up removal (R-001)");
    assert_eq!(retired.evidence[0].title(), "Made-up pilot (E-001)");
    assert_eq!(checkout.retirements().all().unwrap(), [retired]);
    checkout.writes(TOOL, "made up again\n");
    checkout.has_one_problem(&[
        "Made-up removal (R-001)",
        TOOL,
        "delete it, or drop the retirement",
        "experiments/retirements/R-001.toml",
        RETURN_WHEN,
    ]);
}

#[test]
fn a_directory_and_a_dangling_link_still_exist() {
    let checkout = Checkout::with_guidance_and_a_tool();
    std::os::unix::fs::symlink("gone", checkout.dir.path().join("dangling")).unwrap();
    for path in ["tools", "dangling"] {
        let new = retirement(Retires::Scope(Scope {
            path: String::from(path),
            text: None,
        }));
        checkout.refuses(&new, &[path, "still exists"]);
    }
}

#[test]
fn a_text_is_retired_once_it_has_left_its_file_or_the_file_is_gone() {
    let checkout = Checkout::with_guidance_and_a_tool();
    checkout.refuses(
        &of_the_reminder(),
        &["docs/made-up.md still contains it", "take the text out"],
    );
    checkout.takes_the_reminder_out();
    checkout.retirements().retire(&of_the_reminder()).unwrap();
    checkout.writes(GUIDANCE, REMINDER);
    checkout.has_one_problem(&["Made-up removal (R-001)", "still contains it", RETURN_WHEN]);
    checkout.deletes(GUIDANCE);
    assert_eq!(checkout.problems(), [""; 0]);
}

#[test]
fn a_text_is_found_in_a_file_that_is_not_all_text_and_refused_from_a_directory() {
    let checkout = Checkout::with_guidance_and_a_tool();
    let mut held = vec![0xff, 0xfe];
    held.extend(REMINDER.as_bytes());
    std::fs::write(checkout.dir.path().join(GUIDANCE), held).unwrap();
    checkout.refuses(&of_the_reminder(), &["still contains it"]);
    let new = retirement(Retires::Scope(Scope {
        path: String::from("docs"),
        text: Some(String::from(REMINDER)),
    }));
    checkout.refuses(&new, &["docs, which cannot be read", "name a file of text"]);
}

#[test]
fn an_adoption_is_retired_once_its_text_is_gone_and_is_in_force_no_longer() {
    let checkout = Checkout::with_guidance_and_a_tool();
    checkout.adopts();
    let kept = std::fs::read(checkout.adoptions().path("A-001".parse().unwrap())).unwrap();
    checkout.refuses(
        &of_the_adoption(),
        &["Made-up reminder (A-001)", "docs/made-up.md still contains"],
    );
    checkout.takes_the_reminder_out();
    checkout.has_one_problem(&["A-001.toml", "does not contain"]);
    let retired = checkout.retirements().retire(&of_the_adoption()).unwrap();
    assert_eq!(
        retired.adoption.as_ref().unwrap().titled(),
        "Made-up reminder (A-001)"
    );

    let adopted = checkout.adoptions().all().unwrap();
    assert_eq!(adopted[0].retired_by, Some(retired.retirement));
    assert_eq!(
        std::fs::read(checkout.adoptions().path("A-001".parse().unwrap())).unwrap(),
        kept
    );
    std::fs::remove_dir_all(checkout.dir.path().join("docs")).unwrap();
    assert_eq!(checkout.problems(), [""; 0]);
}

#[test]
fn a_retired_adoption_keeps_its_file_and_its_number() {
    let checkout = Checkout::with_guidance_and_a_tool();
    checkout.adopts();
    checkout.takes_the_reminder_out();
    checkout.retirements().retire(&of_the_adoption()).unwrap();

    let file = checkout.adoptions().path("A-001".parse().unwrap());
    let kept = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    checkout.has_one_problem(&[
        "R-001.toml retires the adoption A-001, which does not exist",
        "restore",
        "experiments/adoptions/A-001.toml",
    ]);
    std::fs::write(&file, kept).unwrap();

    checkout.writes(GUIDANCE, "- Ask first.\n");
    let next = checkout.adoptions().adopt(&NewAdoption {
        title: String::from("Made-up shorter reminder"),
        scope: vec![Scope {
            path: String::from(GUIDANCE),
            text: Some(String::from("- Ask first.")),
        }],
        replaces: String::from("Made-up reminder (A-001)"),
        evidence: vec!["E-001".parse().unwrap()],
        reopen_when: String::from("a made-up model asks unprompted"),
        issue: None,
        rewords: Vec::new(),
        default_arm: None,
    });
    assert_eq!(next.unwrap().adoption.id().to_string(), "A-002");
    let adopted = checkout.adoptions().all().unwrap();
    let is_retired: Vec<_> = adopted.iter().map(|it| it.retired_by.is_some()).collect();
    assert_eq!(is_retired, [true, false]);
}

#[test]
fn an_adoption_is_retired_once() {
    let checkout = Checkout::with_guidance_and_a_tool();
    checkout.adopts();
    checkout.takes_the_reminder_out();
    checkout.retirements().retire(&of_the_adoption()).unwrap();
    let says = "retires Made-up reminder (A-001), which Made-up removal (R-001) retires too";
    let refused = checkout.retirements().retire(&of_the_adoption());
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains(says), "{refused}");
    let first = checkout.retirements().path("R-001".parse().unwrap());
    let copy = std::fs::read_to_string(first).unwrap();
    checkout.writes_retirement("R-002", &copy.replace("R-001", "R-002"));
    checkout.has_one_problem(&["R-002.toml", says]);
}

#[test]
fn evidence_is_a_settled_experiment_or_a_sentence_of_what_was_observed() {
    let checkout = Checkout::with_guidance_and_a_tool();
    checkout.deletes(TOOL);
    checkout.creates("Made-up second", "inconclusive");
    for (id, says) in [
        (
            "E-002",
            "Made-up second (E-002), which is closed as inconclusive",
        ),
        ("E-009", "evidence E-009, which does not exist"),
    ] {
        let mut new = of_the_tool();
        new.evidence = vec![id.parse().unwrap()];
        checkout.refuses(&new, &[says]);
    }
    for (evidence, observed) in [
        (Vec::new(), of_the_tool().observed),
        (of_the_tool().evidence, None),
    ] {
        let mut new = of_the_tool();
        (new.evidence, new.observed) = (evidence, observed);
        checkout.retirements().retire(&new).unwrap();
    }
    let reopened = checkout
        .records()
        .reopen("E-001".parse().unwrap(), "a made-up doubt");
    reopened.unwrap();
    assert_eq!(checkout.problems(), [""; 0]);
}

#[test]
fn a_retirement_without_evidence_or_a_condition_for_return_is_refused() {
    type Blanks = fn(&mut NewRetirement);
    let blanks: [(&str, Blanks); 6] = [
        ("title", |new| new.title = String::from(" ")),
        ("evidence or observed", |new| {
            new.evidence.clear();
            new.observed = None;
        }),
        ("observed", |new| new.observed = Some(String::from("\n"))),
        ("return_when", |new| new.return_when.clear()),
        ("retires.path", |new| {
            new.retires = Retires::Scope(Scope {
                path: String::new(),
                text: None,
            });
        }),
        ("retires.text", |new| {
            new.retires = Retires::Scope(Scope {
                path: String::from(GUIDANCE),
                text: Some(String::from(" ")),
            });
        }),
    ];
    let checkout = Checkout::with_guidance_and_a_tool();
    checkout.deletes(TOOL);
    for (field, blank) in blanks {
        let mut new = of_the_tool();
        blank(&mut new);
        checkout.refuses(&new, &[&format!("does not say its {field}:")]);
    }

    let by_hand = "id = \"R-001\"\ntitle = \"Made-up removal\"\n";
    let retires = "[retires]\npath = \"tools/made-up.sh\"\n";
    let return_when = "return_when = \"it is missed\"\n";
    let observed = "observed = \"it went unused\"\n";
    checkout.writes_retirement("R-001", &format!("{by_hand}{return_when}{retires}"));
    checkout.has_one_problem(&["R-001.toml does not say its evidence or observed:"]);
    checkout.writes_retirement("R-001", &format!("{by_hand}{observed}{retires}"));
    checkout.has_one_problem(&["is not a retirement record", "missing field `return_when`"]);
    checkout.writes_retirement(
        "R-001",
        &format!("{by_hand}{observed}{return_when}{retires}"),
    );
    assert_eq!(checkout.problems(), [""; 0]);
}

#[test]
fn a_retirement_names_one_thing_by_a_path_from_the_repos_root() {
    let checkout = Checkout::with_guidance_and_a_tool();
    for path in ["../made-up.sh", "/made/up.sh", "./tools", "tools/"] {
        let new = retirement(Retires::Scope(Scope {
            path: String::from(path),
            text: None,
        }));
        checkout.refuses(&new, &["no path from the repo's root"]);
    }
    let words = vec!["word"; 121].join(" ");
    let mut new = of_the_reminder();
    new.retires = Retires::Scope(Scope {
        path: String::from(GUIDANCE),
        text: Some(words.clone()),
    });
    checkout.refuses(&new, &["121 words of text from docs/made-up.md"]);
    checkout.deletes(TOOL);
    let mut new = of_the_tool();
    new.observed = Some(words);
    checkout.refuses(&new, &["121 words in observed"]);
    new.observed = Some(String::from("nothing in /made/up.log"));
    checkout.refuses(&new, &["outside the repo in observed"]);

    for retires in [
        "",
        "text = \"word\"",
        "path = \"gone\"\nadoption = \"A-001\"",
        "text = \"word\"\nadoption = \"A-001\"",
    ] {
        checkout.writes_retirement(
            "R-001",
            &format!(
                "id = \"R-001\"\ntitle = \"Made-up\"\nobserved = \"unused\"\nreturn_when = \"missed\"\n[retires]\n{retires}\n"
            ),
        );
        checkout.has_one_problem(&["R-001.toml", "retires names one thing"]);
    }
}

#[test]
fn a_dropped_retirement_leaves_a_gap_that_passes_and_the_next_follows_the_highest() {
    let checkout = Checkout::with_guidance_and_a_tool();
    checkout.takes_the_reminder_out();
    checkout.retirements().retire(&of_the_reminder()).unwrap();
    checkout.deletes(TOOL);
    checkout.retirements().retire(&of_the_tool()).unwrap();
    checkout.writes(GUIDANCE, REMINDER);
    checkout.has_one_problem(&["R-001.toml"]);
    checkout.deletes("experiments/retirements/R-001.toml");
    assert_eq!(checkout.problems(), [""; 0]);
    let next = checkout.retirements().retire(&of_the_tool()).unwrap();
    assert_eq!(next.retirement.id().to_string(), "R-003");
}

#[test]
fn a_broken_record_elsewhere_stops_a_retirement_and_is_reported_as_itself() {
    let checkout = Checkout::with_guidance_and_a_tool();
    checkout.deletes(TOOL);
    checkout.adopts();
    checkout.writes("experiments/adoptions/A-001.toml", "id = ");
    let refused = checkout.retirements().retire(&of_the_adoption());
    let refused = refused.unwrap_err();
    assert!(matches!(refused, Error::Problems(_)), "{refused}");
    assert!(
        refused.to_string().contains("is not an adoption record"),
        "{refused}"
    );
    assert!(!checkout.dir.path().join("experiments/retirements").exists());
}
