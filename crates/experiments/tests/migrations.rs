#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use experiments::{
    Adoptions, Closing, Error, Id, MIGRATIONS_DIRECTORY, Migrated, Migrations, New, NewRetirement,
    OldImplementation, Records, Retirements, Retires, RouteSide, Scope, Slug,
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

const NOTHING_MOVED: &str = r#"# A made-up migration.
title = "Made-up line counter"

[old]
name = "count-v1"
path = "tools/count-v1"

[new]
name = "count-v2"
path = "tools/count-v2"

[[route]] # the common one
name = "ascii"
authoritative = "old" # for now
advance_when = 'a made-up trial counts "plain" text'

[[route]]
advance_when = """
a made-up trial
counts both line ends"""
name = "crlf"
authoritative = "old"

# Nobody has tried this one.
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

    fn holds(&self) -> String {
        std::fs::read_to_string(
            self.dir
                .path()
                .join(MIGRATIONS_DIRECTORY)
                .join("count.toml"),
        )
        .unwrap()
    }

    fn advances(&self, route: &str, evidence: &str) -> Result<Migrated, Error> {
        Migrations::of_checkout(self.dir.path()).advance(
            &slug("count"),
            &slug(route),
            evidence.parse().unwrap(),
        )
    }

    fn returns(&self, route: &str, reason: &str) -> Result<Migrated, Error> {
        Migrations::of_checkout(self.dir.path()).return_to_old(&slug("count"), &slug(route), reason)
    }

    fn retires(&self, path: &str, text: Option<&str>) -> Result<(), Error> {
        Retirements::of_checkout(self.dir.path())
            .retire(&NewRetirement {
                title: String::from("Made-up removal"),
                retires: Retires::Scope(Scope {
                    path: String::from(path),
                    text: text.map(String::from),
                }),
                evidence: Vec::new(),
                observed: Some(String::from("nobody ran it")),
                return_when: String::from("it is missed"),
                rewords: Vec::new(),
            })
            .map(|_| ())
    }

    #[track_caller]
    fn stays_as(&self, text: &str, refused: Result<Migrated, Error>, says: &[&str]) {
        let refused = refused.unwrap_err().to_string();
        for part in says {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        assert_eq!(self.holds(), text);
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

fn sides(migrated: &Migrated) -> Vec<RouteSide> {
    ["ascii", "crlf", "empty-file"]
        .map(|route| migrated.migration.authoritative(&slug(route)).unwrap())
        .to_vec()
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
        checkout.refuses(&on_third, &[&says, "migration return count ascii --reason"]);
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

#[test]
fn an_advance_moves_one_route_and_leaves_every_other_line_of_the_file() {
    let checkout = Checkout::with_two_supported_experiments();
    checkout.writes("count.toml", NOTHING_MOVED);
    let migrated = checkout.advances("ascii", "E-001").unwrap();
    assert_eq!(migrated, checkout.reads("count").unwrap());
    assert_eq!(
        sides(&migrated),
        [RouteSide::New, RouteSide::Old, RouteSide::Old]
    );
    assert_eq!(
        checkout.holds(),
        NOTHING_MOVED
            .replace("\"old\" # for now", "\"new\" # for now")
            .replace(
                "\"plain\" text'\n",
                "\"plain\" text'\nevidence = [\"E-001\"]\n"
            )
    );
}

#[test]
fn a_route_in_an_inline_list_is_moved_too() {
    let checkout = Checkout::with_two_supported_experiments();
    let (top, _) = NOTHING_MOVED.split_once("[old]").unwrap();
    checkout.writes(
        "count.toml",
        &format!(
            "{top}old = {{ name = \"count-v1\", path = \"v1\" }}\nnew = {{ name = \"count-v2\", path = \"v2\" }}\nroute = [\n  {{ name = \"ascii\", authoritative = \"old\", advance_when = \"it is counted\" }},\n  {{ name = \"crlf\", authoritative = \"old\", advance_when = \"it is counted\" }},\n]\n"
        ),
    );
    checkout.advances("crlf", "E-002").unwrap();
    checkout.returns("crlf", "it was counted wrong").unwrap();
    let migrated = checkout.advances("crlf", "E-001").unwrap();
    assert_eq!(migrated, checkout.reads("count").unwrap());
    let sides: Vec<_> = migrated
        .migration
        .routes
        .iter()
        .map(|it| it.side())
        .collect();
    assert_eq!(sides, [RouteSide::Old, RouteSide::New]);
}

#[test]
fn an_advance_is_refused_without_an_experiment_closed_as_supported() {
    let checkout = Checkout::with_two_supported_experiments();
    checkout.writes("count.toml", NOTHING_MOVED);
    let third = checkout.creates("Made-up third");
    let refuses = |evidence: &str, says: &[&str]| {
        checkout.stays_as(NOTHING_MOVED, checkout.advances("crlf", evidence), says);
    };
    refuses("E-009", &["there is no experiment E-009"]);
    refuses(
        "E-003",
        &["the route crlf", "Made-up third (E-003), which is open"],
    );
    for outcome in ["inconclusive", "refuted", "abandoned"] {
        checkout.closes(third, outcome);
        let says = format!("Made-up third (E-003), which is closed as {outcome}");
        refuses("E-003", &[&says]);
        checkout.records().reopen(third, "counted wrong").unwrap();
    }
    checkout.stays_as(
        NOTHING_MOVED,
        checkout.advances("tabs", "E-001"),
        &["does not list the route tabs"],
    );
}

#[test]
fn a_route_moves_only_to_the_side_it_is_not_on() {
    let checkout = Checkout::with_two_supported_experiments();
    checkout.writes("count.toml", COUNT);
    checkout.stays_as(
        COUNT,
        checkout.advances("ascii", "E-002"),
        &["the route ascii on the new side already"],
    );
    checkout.stays_as(
        COUNT,
        checkout.returns("empty-file", "it was counted wrong"),
        &["the route empty-file on the old side already"],
    );
    checkout.stays_as(
        COUNT,
        checkout.returns("ascii", " "),
        &["the reason is blank"],
    );
}

#[test]
fn a_return_keeps_the_evidence_beside_the_reason_and_so_does_the_next_advance() {
    let checkout = Checkout::with_two_supported_experiments();
    checkout.writes("count.toml", COUNT);
    let migrated = checkout.returns("crlf", " it lost a line\n").unwrap();
    assert_eq!(migrated, checkout.reads("count").unwrap());
    assert_eq!(
        sides(&migrated),
        [RouteSide::New, RouteSide::Old, RouteSide::Old]
    );
    let kept = |migrated: &Migrated| {
        let returned = migrated.migration.routes[1].returned().to_vec();
        assert_eq!(returned.len(), 1);
        let titles: Vec<_> = migrated
            .cited(&returned[0].evidence)
            .map(|record| record.title())
            .collect();
        assert_eq!(
            titles,
            ["Made-up line ends (E-002)", "Made-up plain text (E-001)"]
        );
        assert_eq!(returned[0].reason, "it lost a line");
    };
    kept(&migrated);
    let migrated = checkout.advances("crlf", "E-002").unwrap();
    assert_eq!(migrated.migration.routes[1].evidence().len(), 1);
    kept(&migrated);
}

#[test]
fn routes_whose_shared_evidence_is_reopened_are_each_moved_back_while_the_gate_is_red() {
    let checkout = Checkout::with_two_supported_experiments();
    checkout.writes("count.toml", COUNT);
    let first = "E-001".parse().unwrap();
    checkout.records().reopen(first, "counted wrong").unwrap();
    assert_eq!(checkout.problems().len(), 2);
    let before = checkout.holds();
    checkout.stays_as(
        &before,
        checkout.advances("empty-file", "E-002"),
        &["moved no route", "the route ascii on the new side by"],
    );
    checkout.returns("ascii", "its trial is in doubt").unwrap();
    assert_eq!(checkout.problems().len(), 1);
    let migrated = checkout.returns("crlf", "its trial is in doubt").unwrap();
    assert_eq!(checkout.problems(), [""; 0]);
    assert_eq!(sides(&migrated), [RouteSide::Old; 3]);
}

#[test]
fn a_return_says_its_reason_and_evidence_that_exists() {
    let checkout = Checkout::with_two_supported_experiments();
    let returned = |returned: &str| {
        edited(
            "authoritative = \"old\"\n",
            &format!("authoritative = \"old\"\nreturned = [{returned}]\n"),
        )
    };
    let number = "number 1 from the top";
    checkout.refuses(
        &returned("{ evidence = [\"E-001\"], reason = \" \" }"),
        &["the route empty-file", number, "without the reason of that"],
    );
    checkout.refuses(
        &returned("{ evidence = [], reason = \"it lost a line\" }"),
        &["the route empty-file", number, "without the evidence of"],
    );
    checkout.refuses(
        &returned("{ evidence = [\"E-009\"], reason = \"it lost a line\" }"),
        &["the evidence E-009, which does not exist"],
    );
    checkout.refuses(
        &returned("{ evidence = [\"E-001\"], reason = \"see /made/up\" }"),
        &["outside the repo in route (empty-file) returned (item 1) reason"],
    );
}

#[test]
fn the_old_path_is_retired_only_once_no_route_is_on_the_old_side() {
    let checkout = Checkout::with_two_supported_experiments();
    checkout.writes("count.toml", NOTHING_MOVED);
    for (route, left) in [
        ("ascii", "the routes ascii, crlf, empty-file:"),
        ("crlf", "the routes crlf, empty-file:"),
        ("empty-file", "the route empty-file:"),
    ] {
        for path in ["tools/count-v1", "tools"] {
            let refused = checkout.retires(path, None).unwrap_err().to_string();
            for part in [
                left,
                "Made-up line counter (count)",
                "migration advance count",
            ] {
                assert!(refused.contains(part), "{part}: {refused}");
            }
        }
        let needed = checkout.reads("count").unwrap().old;
        assert_eq!(needed, OldImplementation::Needed);
        checkout.advances(route, "E-001").unwrap();
    }
    let free = checkout.reads("count").unwrap().old;
    assert_eq!(free, OldImplementation::NoLongerNeeded);
    checkout.retires("tools/count-v1", None).unwrap();
    let OldImplementation::Retired(retirement) = checkout.reads("count").unwrap().old else {
        panic!("the old implementation is not shown as retired");
    };
    assert_eq!(retirement.titled(), "Made-up removal (R-001)");
    let before = checkout.holds();
    checkout.stays_as(
        &before,
        checkout.returns("crlf", "it lost a line"),
        &[
            "moved no route",
            "Made-up removal (R-001) retires tools/count-v1",
            "the route crlf:",
            "put tools/count-v1 back",
        ],
    );
}

#[test]
fn a_retirement_beside_the_old_path_or_of_a_text_in_it_does_not_wait_for_the_routes() {
    let checkout = Checkout::with_two_supported_experiments();
    checkout.writes("count.toml", NOTHING_MOVED);
    checkout.retires("tools/count", None).unwrap();
    checkout
        .retires("tools/count-v1", Some("--verbose"))
        .unwrap();
    assert_eq!(
        checkout.reads("count").unwrap().old,
        OldImplementation::Needed
    );
}
