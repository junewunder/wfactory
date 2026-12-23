#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use experiments::{
    Adoptions, Closing, Id, MIGRATIONS_DIRECTORY, Migrated, Migrations, New, Records, RouteSide,
    Slug,
};

const COUNT: &str = r#"title = "Made-up line counter"

[old]
name = "count-v1"
path = "tools/count-v1"

[new]
name = "count-v2"
path = "tools/count-v2"

[[route]]
name = "ascii"
authoritative = "new"
evidence = ["E-001"]

[[route]]
name = "crlf"
authoritative = "new"
evidence = ["E-002", "E-001"]

[[route]]
name = "empty-file"
authoritative = "old"
advance_when = "a made-up trial counts an empty file"
"#;

struct Checkout {
    dir: tempfile::TempDir,
}

impl Checkout {
    fn with_two_supported_experiments() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
        };
        checkout.closes(checkout.creates("Made-up plain text"), "supported");
        checkout.closes(checkout.creates("Made-up line ends"), "supported");
        checkout
    }

    fn records(&self) -> Records {
        Records::of_checkout(self.dir.path())
    }

    fn creates(&self, name: &str) -> Id {
        self.records()
            .create(&New {
                name: String::from(name),
                question: String::from("Do both count alike?"),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            })
            .unwrap()
            .id()
    }

    fn closes(&self, id: Id, outcome: &str) {
        let closing = Closing {
            outcome: String::from(outcome),
            learned: vec![String::from("it was counted")],
            uncertain: String::from("nothing"),
            next: String::from("nothing"),
        };
        self.records().close(id, &closing, &[]).unwrap();
    }

    fn writes(&self, name: &str, text: &str) {
        let directory = self.dir.path().join(MIGRATIONS_DIRECTORY);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join(name), text).unwrap();
    }

    fn reads(&self, slug: &str) -> Result<Migrated, experiments::Error> {
        Migrations::of_checkout(self.dir.path()).read(&slug.parse().unwrap())
    }

    fn problems(&self) -> Vec<String> {
        Adoptions::of_checkout(self.dir.path())
            .all()
            .err()
            .map(|problems| problems.0.iter().map(ToString::to_string).collect())
            .unwrap_or_default()
    }

    #[track_caller]
    fn refuses(&self, text: &str, says: &[&str]) {
        self.writes("count.toml", text);
        let problems = self.problems();
        assert_eq!(problems.len(), 1, "{problems:#?}");
        for part in [&["experiments/migrations/count.toml"], says].concat() {
            assert!(problems[0].contains(part), "{part}: {}", problems[0]);
        }
        assert!(self.reads("count").is_err());
    }
}

fn edited(from: &str, to: &str) -> String {
    assert_eq!(COUNT.matches(from).count(), 1, "{from}");
    COUNT.replace(from, to)
}

fn slug(text: &str) -> Slug {
    text.parse().unwrap()
}

#[test]
fn two_routes_on_the_new_side_leave_the_third_on_the_old_and_an_unlisted_one_unanswered() {
    let checkout = Checkout::with_two_supported_experiments();
    checkout.writes("count.toml", COUNT);
    assert_eq!(checkout.problems(), [""; 0]);
    let migrated = checkout.reads("count").unwrap();
    let migration = &migrated.migration;
    assert_eq!(migration.titled(), "Made-up line counter (count)");
    for (route, side, name) in [
        ("ascii", RouteSide::New, "count-v2"),
        ("crlf", RouteSide::New, "count-v2"),
        ("empty-file", RouteSide::Old, "count-v1"),
    ] {
        let answered = migration.authoritative(&slug(route)).unwrap();
        assert_eq!(answered, side, "{route}");
        assert_eq!(migration.implementation(answered).name, name);
    }
    let cited: Vec<_> = migrated
        .evidence(&migration.routes[1])
        .map(|record| record.title())
        .collect();
    assert_eq!(
        cited,
        ["Made-up line ends (E-002)", "Made-up plain text (E-001)"]
    );

    let refused = migration.authoritative(&slug("tabs")).unwrap_err();
    for part in [
        "Made-up line counter (count) does not list the route tabs",
        "add it on the old side in experiments/migrations/count.toml",
        "authoritative = \"old\"",
    ] {
        assert!(refused.to_string().contains(part), "{part}: {refused}");
    }
}

#[test]
fn a_route_is_on_the_new_side_only_by_an_experiment_that_stands_closed_as_supported() {
    let checkout = Checkout::with_two_supported_experiments();
    for unproved in ["", "evidence = []\n"] {
        checkout.refuses(
            &edited("evidence = [\"E-001\"]\n", unproved),
            &[
                "the route ascii on the new side without evidence",
                "advance_when",
            ],
        );
    }
    checkout.refuses(
        &edited("[\"E-001\"]", "[\"E-009\"]"),
        &["the evidence E-009, which does not exist"],
    );
    let third = checkout.creates("Made-up third");
    let on_third = edited("[\"E-001\"]", "[\"E-001\", \"E-003\"]");
    let refuses_as = |standing: &str| {
        let says = format!(
            "the route ascii on the new side by Made-up third (E-003), which is {standing}"
        );
        checkout.refuses(&on_third, &[&says, "put it on the old side"]);
    };
    refuses_as("open");
    for outcome in ["refuted", "inconclusive", "abandoned", "supported"] {
        checkout.closes(third, outcome);
        if outcome == "supported" {
            assert_eq!(checkout.problems(), [""; 0]);
        } else {
            refuses_as(&format!("closed as {outcome}"));
        }
        checkout
            .records()
            .reopen(third, "it was counted wrong")
            .unwrap();
        refuses_as("open");
    }
}

#[test]
fn a_route_on_the_old_side_says_what_would_advance_it_and_cites_nothing() {
    let checkout = Checkout::with_two_supported_experiments();
    let advance = "advance_when = \"a made-up trial counts an empty file\"\n";
    for unsaid in ["", "advance_when = \" \"\n"] {
        checkout.refuses(
            &edited(advance, unsaid),
            &[
                "the route empty-file on the old side",
                "write that in its advance_when",
            ],
        );
    }
    checkout.refuses(
        &edited(advance, &format!("{advance}evidence = [\"E-001\"]\n")),
        &["is not a migration record", "unknown field `evidence`"],
    );
}

#[test]
fn a_route_names_its_side_and_no_two_routes_have_one_name() {
    let checkout = Checkout::with_two_supported_experiments();
    checkout.refuses(
        &edited("authoritative = \"old\"\n", ""),
        &["is not a migration record", "authoritative"],
    );
    checkout.refuses(
        &edited("authoritative = \"old\"", "authoritative = \"both\""),
        &["unknown variant `both`", "`old`", "`new`"],
    );
    checkout.refuses(
        &edited("name = \"empty-file\"", "name = \"ascii\""),
        &["lists the route ascii twice", "keep one of the two"],
    );
    checkout.refuses(
        &edited("name = \"empty-file\"", "name = \"Empty file\""),
        &["\"Empty file\" is no slug"],
    );
}

#[test]
fn a_migration_says_its_title_and_both_implementations_and_has_a_route() {
    let checkout = Checkout::with_two_supported_experiments();
    for (from, to, says) in [
        (
            "\"Made-up line counter\"",
            "\" \"",
            "does not say its title:",
        ),
        ("\"count-v1\"", "\"\"", "does not say its old.name:"),
        ("\"tools/count-v2\"", "\"\"", "does not say its new.path:"),
        ("line counter", "line\\ncounter", "title that spans lines"),
        (
            "\"tools/count-v2\"",
            "\"/made/up\"",
            "no path from the repo's root",
        ),
        (
            "an empty file\"",
            "/made/up\"",
            "outside the repo in route (empty-file) advance_when",
        ),
    ] {
        checkout.refuses(&edited(from, to), &[says]);
    }
    checkout.refuses(
        COUNT.split("[[route]]").next().unwrap(),
        &["does not say its route:", "at least one [[route]]"],
    );
}

#[test]
fn a_migration_is_found_by_its_files_slug_and_every_files_problems_are_reported_at_once() {
    let checkout = Checkout::with_two_supported_experiments();
    let refused = checkout.reads("count").unwrap_err().to_string();
    assert!(refused.contains("This checkout has none"), "{refused}");
    checkout.writes("count.toml", COUNT);
    let refused = checkout.reads("counter").unwrap_err().to_string();
    for part in [
        "there is no migration counter",
        "There are: Made-up line counter (count)",
    ] {
        assert!(refused.contains(part), "{part}: {refused}");
    }

    checkout.writes("Count_2.toml", COUNT);
    checkout.writes("empty.toml", "title = ");
    checkout.writes("twice.toml", &edited("name = \"crlf\"", "name = \"ascii\""));
    let problems = checkout.problems();
    assert_eq!(problems.len(), 3, "{problems:#?}");
    let problems = problems.join("\n");
    for part in [
        "Count_2.toml is named for no migration",
        "empty.toml is not a migration record",
        "twice.toml lists the route ascii twice",
    ] {
        assert!(problems.contains(part), "{part}: {problems}");
    }
}
