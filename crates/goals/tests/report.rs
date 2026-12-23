#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use goals::{
    Demonstrated, Fact, LISTING_FILE, Landed, Listed, Listing, Parent, Places, Report, Sources,
    report,
};
use regex::Regex;
use store::Store;
use tracker::{
    ADD_UNIT_STEP, AskedBy, Cursor, FencePullRequest, NewFence, NewQuestion, Outside,
    PULL_REQUEST_LANDED_STEP, QuestionOption,
};
use wf::{Holds, SignedDuration, Timestamp, Tracker, UnitId, Value, issue_key, json};

const REPO: &str = "o/r";
const PARTS: [(&str, &str); 5] = [
    ("What you asked for", "what_you_asked_for"),
    ("What you can do now", "what_you_can_do_now"),
    ("How we know", "how_we_know"),
    ("What remains uncertain", "what_remains_uncertain"),
    ("Decision needed", "decision_needed"),
];

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn later(seconds: i64) -> Timestamp {
    now()
        .checked_add(SignedDuration::from_secs(seconds))
        .unwrap()
}

fn url(number: u64) -> String {
    format!("https://github.test/{REPO}/issues/{number}")
}

fn issue(number: u64, title: &str, reason: Option<&str>, parent: Option<(u64, &str)>) -> Listed {
    Listed {
        number,
        url: url(number),
        state: String::from("open"),
        title: Some(title.to_owned()),
        reason: reason.map(str::to_owned),
        parent: parent.map(|(number, title)| Parent {
            number,
            url: url(number),
            title: Some(title.to_owned()),
        }),
        created_at: Some(later(-3600)),
        closed_at: None,
    }
}

struct World {
    dir: tempfile::TempDir,
    listing: Listing,
}

impl World {
    fn with(issues: Vec<Listed>) -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
            listing: Listing {
                read_at: now(),
                repo: String::from(REPO),
                limit: 100,
                issues,
            },
        }
    }

    fn of_two_goals() -> World {
        let friday = Some((1, "Release on Fridays"));
        World::with(vec![
            issue(
                1,
                "Release on Fridays",
                Some("Users wait too long since #2 and o/r#3 slipped, see x/y#8."),
                None,
            ),
            issue(2, "Sign the archive", None, friday),
            issue(3, "Upload the archive", None, friday),
            issue(4, "Announce what #2 signed", None, friday),
            issue(9, "Tidy up", Some("Dust gathers."), None),
        ])
    }

    fn store(&self) -> Store {
        Store::open(&self.dir.path().join("state.db"), uuid::Uuid::nil()).unwrap()
    }

    fn works_on(&self, number: u64, title: &str) -> UnitId {
        let fence = NewFence {
            repo: String::from(REPO),
            issue: number,
            claim: "c".repeat(40),
        };
        let candidate = Outside::new(&issue_key(REPO, number), title, "issue");
        Tracker::new(&mut self.store())
            .claim_outside_fenced(
                "lane",
                SignedDuration::from_mins(5),
                now(),
                &candidate,
                &fence,
            )
            .unwrap()
            .unwrap()
            .unit
            .id
    }

    fn lands(&self, number: u64, title: &str, pull_request: u64) -> UnitId {
        let unit = self.works_on(number, title);
        let mut store = self.store();
        let opened = FencePullRequest {
            number: pull_request,
            url: format!("https://github.test/{REPO}/pull/{pull_request}"),
        };
        Tracker::new(&mut store)
            .fence_opened(unit, 1, &opened)
            .unwrap();
        let landed = format!("landed-{number}");
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 1, ?2, ?3, 0)",
            rusqlite::params![
                unit.0,
                PULL_REQUEST_LANDED_STEP,
                json!({"commit": landed}).to_string()
            ],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?2, ended_at = 0 WHERE unit = ?1",
            rusqlite::params![unit.0, json!(landed).to_string()],
        )
        .unwrap();
        unit
    }

    fn files(&self, parent: UnitId, child: UnitId) {
        let store = self.store();
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 1, ?2, ?3, 0)",
            rusqlite::params![parent.0, ADD_UNIT_STEP, json!({"key": "text"}).to_string()],
        )
        .unwrap();
        let filed = json!({"unit": child, "filed": true});
        sql.execute(
            "UPDATE effect SET result = ?2, ended_at = 0 WHERE unit = ?1",
            rusqlite::params![parent.0, filed.to_string()],
        )
        .unwrap();
    }

    fn sticks(&self, unit: UnitId, why: &str) {
        Tracker::new(&mut self.store())
            .escalate(unit, 1, why, now())
            .unwrap();
    }

    fn asks(&self, unit: UnitId, name: Option<&str>, title: &str) {
        let question = NewQuestion {
            title,
            name,
            asked_by: Some(AskedBy { unit, attempt: 1 }),
            ..NewQuestion::default()
        };
        Tracker::new(&mut self.store())
            .add_question(&question, now())
            .unwrap();
    }

    fn reports(&self, active: &dyn Fn(&str) -> Holds) -> Report {
        self.tries(active, None).unwrap()
    }

    fn since(&self, cursor: Cursor) -> Report {
        self.tries(&holds_the_upload, Some(cursor)).unwrap()
    }

    fn cursor(&self) -> Cursor {
        self.reports(&holds_the_upload).cursor
    }

    fn tries(
        &self,
        active: &dyn Fn(&str) -> Holds,
        since: Option<Cursor>,
    ) -> wf::anyhow::Result<Report> {
        report(
            self.dir.path(),
            "factory",
            &Places::of(self.dir.path(), None).unwrap(),
            &self.listing,
            &Sources {
                demonstrated: &|unit| {
                    Fact::Known(Demonstrated {
                        commit: String::from("checked"),
                        check: String::from("gate"),
                        unit,
                    })
                },
                landed: &|commit| {
                    Fact::Known(Landed {
                        commit: commit.to_owned(),
                        branch: String::from("origin/main"),
                    })
                },
                active,
            },
            since,
        )
    }
}

fn holds_the_upload(commit: &str) -> Holds {
    match commit {
        "landed-3" => Holds::Held,
        _ => Holds::NotHeld,
    }
}

fn json_of(report: &Report) -> Value {
    serde_json::to_value(report).unwrap()
}

fn goals_in(words: &str) -> Vec<&str> {
    let (goals, end) = words.rsplit_once("\n--------\n").unwrap();
    assert!(end.lines().last().unwrap().starts_with("cursor: "), "{end}");
    goals.split("\n--------\n").skip(1).collect()
}

fn parts_of(goal: &str) -> Vec<&str> {
    let starts: Vec<usize> = PARTS
        .iter()
        .map(|(heading, _)| {
            let line = format!("\n{heading}\n");
            assert_eq!(goal.matches(&line).count(), 1, "{heading}: {goal}");
            goal.find(&line).unwrap()
        })
        .collect();
    assert!(starts.is_sorted(), "{starts:?}: {goal}");
    let ends = starts.iter().skip(1).copied().chain([goal.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(start, end)| &goal[*start..end])
        .collect()
}

#[test]
fn each_goal_holds_its_five_parts_in_order_in_words_and_json() {
    let world = World::of_two_goals();
    let signed = world.lands(2, "Sign the archive", 12);
    world.lands(3, "Upload the archive", 13);
    let announced = world.works_on(4, "Announce it");
    world.asks(announced, Some("release-day"), "Which day?");
    world.asks(announced, None, "Which hour?");
    world.asks(signed, Some("settled"), "Which key?");
    Tracker::new(&mut world.store())
        .answer(&"q:settled".parse().unwrap(), None, "The old one", now())
        .unwrap();
    world.sticks(announced, "it failed");
    let report = world.reports(&holds_the_upload);

    let words = report.human();
    let goals = goals_in(&words);
    assert_eq!(goals.len(), 2, "{words}");
    let first = parts_of(goals[0]);
    assert!(
        first[0].starts_with("\nWhat you asked for\nRelease on Fridays (#1)\nUsers wait too long"),
        "{words}"
    );
    assert_eq!(
        first[1].trim(),
        "What you can do now\n- Sign the archive (#2): landed, the run does not have it yet\n- Upload the archive (#3): active, the run has it"
    );
    assert_eq!(
        first[2].trim(),
        "How we know\n- Sign the archive (#2)\n  Check: gate passed on checked\n  Commit: landed-2 on origin/main\n  Pull request: Sign the archive (#12)\n  In the run: not yet\n- Upload the archive (#3)\n  Check: gate passed on checked\n  Commit: landed-3 on origin/main\n  Pull request: Upload the archive (#13)\n  In the run: yes"
    );
    assert_eq!(
        first[3].trim(),
        format!(
            "What remains uncertain\n- Release on Fridays (#1): proposed\n- Announce what Sign the archive (#2) signed (#4): demonstrated, not landed\n- Announce it (unit {announced}): stuck. it failed"
        )
    );
    assert_eq!(
        first[4].trim(),
        "Decision needed\n- Which day? (q:release-day)\n- Which hour? (q:2)"
    );
    assert_eq!(
        goals[1].trim(),
        "What you asked for\nTidy up (#9)\nDust gathers.\n\nWhat you can do now\nNothing yet\n\nHow we know\nNothing to show yet\n\nWhat remains uncertain\n- Tidy up (#9): proposed\n\nDecision needed\nNone"
    );

    let shown = json_of(&report);
    for goal in shown["goals"].as_array().unwrap() {
        let keys: Vec<&str> = goal
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, PARTS.map(|(_, key)| key));
    }
    let first = &shown["goals"][0];
    assert_eq!(
        first["how_we_know"][1],
        json!({
            "issue": {"title": "Upload the archive", "id": "#3"},
            "check": {"fact": "known", "check": "gate", "commit": "checked"},
            "commit": {"fact": "known", "commit": "landed-3", "branch": "origin/main"},
            "pull_request": {
                "title": "Upload the archive",
                "id": "#13",
                "url": "https://github.test/o/r/pull/13"
            },
            "run_has_it": true
        })
    );
    assert_eq!(
        first["decision_needed"],
        json!([
            {"title": "Which day?", "id": "q:release-day"},
            {"title": "Which hour?", "id": "q:2"}
        ])
    );
}

#[test]
fn landed_issues_are_told_under_the_one_request_they_serve() {
    let world = World::of_two_goals();
    world.lands(2, "Sign the archive", 12);
    world.lands(3, "Upload the archive", 13);
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let requests: Vec<&str> = words
        .split("What you asked for\n")
        .skip(1)
        .filter_map(|after| after.lines().next())
        .collect();
    assert_eq!(requests, ["Release on Fridays (#1)", "Tidy up (#9)"]);
    let goals = goals_in(&words);
    let can_do = parts_of(goals[0])[1];
    for title in ["Sign the archive (#2)", "Upload the archive (#3)"] {
        assert_eq!(can_do.matches(title).count(), 1, "{title}: {can_do}");
        assert!(!goals[1].contains(title), "{title}: {}", goals[1]);
    }
}

fn texts<'v>(value: &'v Value, found: &mut Vec<&'v str>) {
    match value {
        Value::String(text) => found.push(text),
        Value::Array(entries) => entries.iter().for_each(|entry| texts(entry, found)),
        Value::Object(fields) => fields
            .iter()
            .filter(|(key, _)| !["id", "url", "command"].contains(&key.as_str()))
            .for_each(|(_, field)| texts(field, found)),
        _ => {}
    }
}

#[test]
fn no_id_appears_without_its_title_before_it_even_in_quoted_text() {
    let world = World::of_two_goals();
    let signed = world.lands(2, "Sign the archive", 12);
    let announced = world.works_on(4, "Announce it");
    world.asks(announced, Some("release-day"), "Does unit 1 wait for #3?");
    world.sticks(
        announced,
        "Unit 1 \"Sign the archive\" and unit 77 wait on q:release-day, q:gone, #12, #404 and \"Sign the archive\" (unit 1, done)",
    );
    let report = world.reports(&|_| Holds::CannotTell {
        why: String::from("unit 1 moved the copy for #9"),
    });
    assert_eq!(signed, UnitId(1));

    let titles = [
        ("#1", "Release on Fridays"),
        ("#2", "Sign the archive"),
        ("#3", "Upload the archive"),
        ("#4", "Announce what Sign the archive (#2) signed"),
        ("#9", "Tidy up"),
        ("#12", "Sign the archive"),
        ("#404", "An issue or pull request not in the list"),
        ("x/y#8", "An issue in another repo"),
        ("unit 1", "Sign the archive"),
        ("unit 2", "Announce it"),
        ("unit 77", "A unit not on record here"),
        ("q:gone", "A question not on record here"),
        (
            "q:release-day",
            "Does Sign the archive (unit 1) wait for Upload the archive (#3)?",
        ),
        ("q:release-day", "Does another unit wait for another issue?"),
    ];
    let ids = Regex::new(r"(?:[\w.-]+/[\w.-]+)?#\d+|(?i:unit) \d+|q:[a-z0-9-]+").unwrap();
    let mut seen = std::collections::BTreeSet::new();
    let mut scan = |text: &str| {
        for id in ids.find_iter(text) {
            let before = text[..id.start()].trim_end_matches(['(', '"', ' ']);
            let named = titles
                .iter()
                .any(|(known, title)| *known == id.as_str() && before.ends_with(title));
            assert!(
                named && text[..id.start()].ends_with('('),
                "{:?} has no title before it: {text}",
                id.as_str()
            );
            seen.insert(id.as_str().to_owned());
        }
    };
    let words = report.human();
    words
        .lines()
        .filter(|line| !line.trim_start().starts_with("factory tracker "))
        .for_each(&mut scan);
    let shown = json_of(&report);
    let mut found = Vec::new();
    texts(&shown["needs_the_owner"], &mut found);
    texts(&shown["goals"], &mut found);
    found.into_iter().for_each(&mut scan);
    for (id, _) in titles {
        assert!(seen.contains(id), "{id} was never printed: {seen:?}");
    }
    assert!(!report.human().contains("(unit 1) \"Sign"));
}

#[test]
fn a_unit_the_issue_queue_filed_is_named_once_by_its_title_without_the_issue_number() {
    let friday = Some((1, "Release on Fridays"));
    let world = World::with(vec![
        issue(
            1,
            "Release on Fridays",
            Some("First #4 Announce it, then #5: Thank them, not #4 Announce items."),
            None,
        ),
        issue(4, "Announce it", None, friday),
        issue(5, "Thank them", None, friday),
        issue(6, "Follow #4 Announce it", None, friday),
    ]);
    let announced = world.works_on(4, "#4 Announce it");
    let thanked = world.works_on(5, "#5 Thank them all");
    let followed = world.works_on(6, "#6 Follow #4 Announce it");
    world.asks(
        thanked,
        Some("wait"),
        &format!("Wait for unit {announced}?"),
    );
    world.sticks(announced, "it failed");
    world.sticks(
        thanked,
        &format!(
            "waits on unit {announced}, unit {announced} \"#4 Announce it\", \"#4 Announce it\" (unit {announced}, stuck), #4 Announce it (unit {announced}) and #4"
        ),
    );
    world.sticks(
        followed,
        &format!(
            "unit {followed} waits on q:wait and \"#6 Follow #4 Announce it\" (unit {followed})"
        ),
    );
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let parts = parts_of(goals_in(&words)[0]);
    assert_eq!(
        parts[0].trim(),
        "What you asked for\nRelease on Fridays (#1)\nFirst Announce it (#4), then Thank them (#5), not Announce it (#4) Announce items."
    );
    let stuck: Vec<&str> = parts[3]
        .lines()
        .filter(|line| line.contains(": stuck. "))
        .collect();
    let named = format!("Announce it (unit {announced})");
    let why = format!(
        "waits on {named}, {named}, \"Announce it\" (unit {announced}, stuck), {named} and Announce it (#4)"
    );
    let follows = format!("Follow Announce it (unit {followed})");
    assert_eq!(
        stuck,
        [
            format!("- {named}: stuck. it failed"),
            format!("- Thank them all (unit {thanked}): stuck. {why}"),
            format!(
                "- Follow Announce it (#4) (unit {followed}): stuck. {follows} waits on Wait for another unit? (q:wait) and \"Follow Announce it (#4)\" (unit {followed})"
            ),
        ]
    );
    assert_eq!(
        parts[4].trim(),
        format!("Decision needed\n- Wait for {named}? (q:wait)")
    );
    let shown = &json_of(&report)["goals"][0];
    assert_eq!(
        shown["what_remains_uncertain"]["stuck"][0]["unit"],
        json!({"title": "Announce it", "id": format!("unit {announced}")})
    );
    assert_eq!(shown["what_remains_uncertain"]["stuck"][1]["why"], why);
}

#[test]
fn every_unknown_fact_is_under_what_remains_uncertain_with_its_reason() {
    let mut world = World::of_two_goals();
    world.lands(2, "Sign the archive", 12);
    world.lands(3, "Upload the archive", 13);
    let unknown = |why: &str| why.to_owned();
    let report = |world: &World| {
        report(
            world.dir.path(),
            "factory",
            &Places::of(world.dir.path(), None).unwrap(),
            &world.listing,
            &Sources {
                demonstrated: &|_| Fact::Unknown {
                    why: unknown("the journal is torn"),
                },
                landed: &|_| Fact::Unknown {
                    why: unknown("the branch is stale"),
                },
                active: &|commit| match commit {
                    "landed-3" => Holds::Held,
                    _ => Holds::CannotTell {
                        why: unknown("no run is open"),
                    },
                },
            },
            None,
        )
        .unwrap()
    };
    let words = report(&world).human();
    let parts = parts_of(goals_in(&words)[0]);
    assert!(!parts[1].contains("Sign the archive"), "{words}");
    assert!(
        parts[2].contains("Check: cannot tell, see What remains uncertain\n  Commit: cannot tell"),
        "{words}"
    );
    let line = |title: &str, what: &str| format!("- {title}: cannot tell {what}\n");
    let uncertain = format!("{}\n", parts[3].trim_end());
    let check = "whether a check passed on its work. the journal is torn";
    let branch = "whether it is on the default branch. the branch is stale";
    let run = "whether the run has it. no run is open";
    for expected in [
        String::from("- Sign the archive (#2): unknown\n"),
        line("Sign the archive (#2)", check),
        line("Sign the archive (#2)", branch),
        line("Sign the archive (#2)", run),
        line("Upload the archive (#3)", check),
        line("Upload the archive (#3)", branch),
    ] {
        assert!(uncertain.contains(&expected), "{expected:?}: {uncertain}");
    }

    world.listing.limit = world.listing.issues.len();
    world.listing.issues[1].title = None;
    world.listing.issues[4].title = None;
    world.listing.issues.remove(0);
    world.listing.limit -= 1;
    let words = report(&world).human();
    let goals = goals_in(&words);
    let left_out = "what it asks for. another account wrote or edited its text";
    for (goal, expected) in [
        (
            0,
            "- Release on Fridays (#1): cannot tell why it was asked.",
        ),
        (
            0,
            "- Release on Fridays (#1): cannot tell whether it has more issues.",
        ),
        (
            0,
            &format!("- An issue another account wrote (#2): cannot tell {left_out}"),
        ),
        (
            1,
            &format!("- An issue another account wrote (#9): cannot tell {left_out}"),
        ),
        (
            1,
            "- An issue another account wrote (#9): cannot tell whether it has more issues.",
        ),
    ] {
        let uncertain = parts_of(goals[goal])[3];
        assert!(uncertain.contains(expected), "{expected:?}: {uncertain}");
    }
}

#[test]
fn a_question_or_a_stuck_unit_of_a_filed_child_counts_as_the_goals() {
    let world = World::of_two_goals();
    let parent = world.works_on(4, "Announce it");
    let stray = world.works_on(50, "Stray");
    let child = world.works_on(51, "Draft the text");
    world.files(parent, child);
    world.asks(child, None, "Which tone?");
    world.asks(stray, None, "Which stray?");
    world.sticks(child, &format!("{} end", "word ".repeat(90)));
    world.sticks(stray, "it strayed");
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let goals = goals_in(&words);
    assert!(goals.iter().all(|goal| !goal.contains("stray")), "{words}");
    let first = words.split("\n--------\n").next().unwrap();
    for said in [
        String::from(
            "- Which tone? (q:1)\n  Goal: Release on Fridays (#1)\n  Issue: Announce what Sign the archive (#2) signed (#4)\n",
        ),
        format!("- Which stray? (q:2)\n  Belongs to no goal: Stray (unit {stray}) asked it\n"),
        format!("- Stray (unit {stray}): stuck. it strayed\n    factory tracker requeue {stray}\n"),
    ] {
        assert!(first.contains(&said), "{said:?}: {first}");
    }
    let parts = parts_of(goals_in(&words)[0]);
    assert!(parts[4].contains("- Which tone? (q:1)"), "{words}");
    let stuck = format!("- Draft the text (unit {child}): stuck. word");
    let line = parts[3]
        .lines()
        .find(|line| line.starts_with(&stuck))
        .unwrap();
    assert!(line.len() < 300 && line.ends_with("word…"), "{line}");
    let whole = &json_of(&report)["goals"][0]["what_remains_uncertain"]["stuck"][0]["why"];
    assert!(whole.as_str().unwrap().ends_with("word end"), "{whole}");
}

fn option(key: &str, label: &str, changes: &str) -> QuestionOption {
    QuestionOption {
        key: key.to_owned(),
        label: label.to_owned(),
        changes: changes.to_owned(),
    }
}

#[test]
fn what_waits_on_the_owner_stands_before_the_first_goal_with_all_it_takes_to_decide() {
    let world = World::of_two_goals();
    let announced = world.works_on(4, "Announce it");
    let signed = world.works_on(2, "Sign the archive");
    let options = [
        option("friday", "On Friday", "It goes out with the release"),
        option("monday", "On Monday", "\nIt waits for #3\nand more"),
        option("never", "Not at all", "Nobody is told"),
    ];
    let which_day = NewQuestion {
        title: "Which day?",
        name: Some("release-day"),
        options: &options,
        default: Some("monday"),
        asked_by: Some(AskedBy {
            unit: announced,
            attempt: 1,
        }),
        blocks: &[announced, signed],
        ..NewQuestion::default()
    };
    let budget = NewQuestion {
        title: "What may it cost?",
        ..NewQuestion::default()
    };
    let mut store = world.store();
    let mut tracker = Tracker::new(&mut store);
    tracker.add_question(&which_day, now()).unwrap();
    tracker.add_question(&budget, now()).unwrap();
    drop(store);
    world.sticks(signed, "\nthe key is gone\nthe whole log follows");

    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let first = words.split("\n--------\n").next().unwrap();
    let expected = format!(
        r#"Needs the owner: 2 open questions and 1 stuck unit

- Which day? (q:release-day)
  Goal: Release on Fridays (#1)
  Issue: Announce what Sign the archive (#2) signed (#4)
  2 units wait on it
  - On Friday: It goes out with the release
    factory tracker answer q:release-day friday --note "Chosen from goals report"
  - On Monday (the default): It waits for Upload the archive (#3)
    factory tracker answer q:release-day monday --note "Chosen from goals report"
  - Not at all: Nobody is told
    factory tracker answer q:release-day never --note "Chosen from goals report"

- What may it cost? (q:2)
  Belongs to no goal: no unit asked it
  No unit waits on it
  Write your answer between the quotes:
    factory tracker answer q:2 --note ""

- Sign the archive (unit {signed}): stuck. the key is gone
    factory tracker requeue {signed}

Goals of o/r, by the issue list read at {}
"#,
        now()
    );
    assert_eq!(first, expected);

    let shown = json_of(&report);
    let keys: Vec<&String> = shown.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "needs_the_owner",
            "repo",
            "read_at",
            "goals",
            "unchanged",
            "cursor"
        ]
    );
    let needs = &shown["needs_the_owner"];
    let day = &needs["questions"][0];
    assert_eq!(
        day["belongs_to"],
        json!({
            "goal": {"title": "Release on Fridays", "id": "#1"},
            "issue": {"title": "Announce what Sign the archive (#2) signed", "id": "#4"}
        })
    );
    assert_eq!(
        (&day["units_waiting"], &day["command"]),
        (&json!(2), &Value::Null)
    );
    assert_eq!(
        day["options"][1],
        json!({
            "key": "monday",
            "label": "On Monday",
            "changes": "It waits for Upload the archive (#3)",
            "default": true,
            "command": "factory tracker answer q:release-day monday --note \"Chosen from goals report\""
        })
    );
    assert_eq!(day["options"][0]["default"], json!(false));
    assert_eq!(
        needs["questions"][1],
        json!({
            "question": {"title": "What may it cost?", "id": "q:2"},
            "belongs_to": null,
            "asked_by": null,
            "units_waiting": 0,
            "options": [],
            "command": "factory tracker answer q:2 --note \"\""
        })
    );
    assert_eq!(
        needs["stuck"],
        json!([{
            "unit": {"title": "Sign the archive", "id": format!("unit {signed}")},
            "why": "the key is gone",
            "command": format!("factory tracker requeue {signed}")
        }])
    );
}

#[test]
fn with_nothing_open_the_first_line_says_nothing_needs_the_owner_and_the_goals_follow() {
    let world = World::of_two_goals();
    let announced = world.works_on(4, "Announce it");
    world.asks(announced, Some("settled"), "Which key?");
    Tracker::new(&mut world.store())
        .answer(&"q:settled".parse().unwrap(), None, "The old one", now())
        .unwrap();
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let expected = format!(
        "Nothing needs the owner: no question is open and no unit is stuck\n\nGoals of o/r, by the issue list read at {}\n\n--------\n",
        now()
    );
    assert!(words.starts_with(&expected), "{words}");
    assert_eq!(
        json_of(&report)["needs_the_owner"],
        json!({"questions": [], "stuck": []})
    );
}

fn shown(report: &Report) -> Vec<String> {
    report
        .goals
        .iter()
        .map(|goal| goal.what_you_asked_for.goal.to_string())
        .collect()
}

fn unchanged(report: &Report) -> usize {
    report.unchanged.as_ref().unwrap().goals
}

#[test]
fn after_one_more_landing_only_its_goal_is_shown_with_the_count_of_the_others() {
    let world = World::of_two_goals();
    world.lands(2, "Sign the archive", 12);
    let first = world.reports(&holds_the_upload);
    assert_eq!(first.unchanged, None);
    assert_eq!(shown(&first), ["Release on Fridays (#1)", "Tidy up (#9)"]);

    world.lands(9, "Tidy up", 19);
    let second = world.since(first.cursor);
    assert_eq!(shown(&second), ["Tidy up (#9)"]);
    assert_eq!(second.goals[0], world.reports(&holds_the_upload).goals[1]);
    let words = second.human();
    assert_eq!(goals_in(&words).len(), 1, "{words}");
    let end = format!(
        "\n--------\n\n1 goal did not change since {}\n\ncursor: {}",
        first.cursor, second.cursor
    );
    assert!(words.ends_with(&end), "{words}");
    assert_eq!(
        json_of(&second)["unchanged"],
        json!({"since": first.cursor, "goals": 1})
    );
    assert_eq!(json_of(&second)["cursor"], json!(second.cursor.to_string()));

    let third = world.since(second.cursor);
    assert_eq!((shown(&third).len(), unchanged(&third)), (0, 2));
    assert_eq!(third.cursor, second.cursor);
}

#[test]
fn readers_with_different_cursors_each_get_their_own_answer_every_time() {
    let world = World::of_two_goals();
    let early = world.cursor();
    world.lands(2, "Sign the archive", 12);
    let late = world.cursor();
    world.lands(9, "Tidy up", 19);

    let of_early = world.since(early);
    let of_late = world.since(late);
    assert_eq!(
        shown(&of_early),
        ["Release on Fridays (#1)", "Tidy up (#9)"]
    );
    assert_eq!(shown(&of_late), ["Tidy up (#9)"]);
    world.reports(&holds_the_upload);
    for (cursor, before) in [(late, &of_late), (early, &of_early), (late, &of_late)] {
        assert_eq!(&world.since(cursor), before);
        assert_eq!(world.since(cursor).human(), before.human());
    }
}

#[test]
fn a_question_still_open_is_listed_though_it_was_asked_before_the_cursor() {
    let world = World::of_two_goals();
    let announced = world.works_on(4, "Announce it");
    world.asks(announced, Some("release-day"), "Which day?");
    world.asks(announced, Some("settled"), "Which hour?");
    Tracker::new(&mut world.store())
        .answer(&"q:settled".parse().unwrap(), None, "Noon", now())
        .unwrap();
    let cursor = world.cursor();

    let quiet = world.since(cursor);
    assert_eq!((shown(&quiet).len(), unchanged(&quiet)), (0, 2));
    let words = quiet.human();
    let first = "Needs the owner: 1 open question\n\n- Which day? (q:release-day)\n  Goal: Release on Fridays (#1)\n";
    assert!(words.starts_with(first), "{words}");
    assert!(words.contains("\n2 goals did not change since "), "{words}");
    assert_eq!(words.matches("(q:release-day)").count(), 1, "{words}");

    world.asks(announced, Some("release-hour"), "Which minute?");
    let asked = world.since(cursor);
    assert_eq!(shown(&asked), ["Release on Fridays (#1)"]);
    let words = asked.human();
    assert!(
        words.starts_with("Needs the owner: 2 open questions\n"),
        "{words}"
    );
    let decisions =
        "\nDecision needed\n- Which day? (q:release-day)\n- Which minute? (q:release-hour)\n";
    assert!(words.contains(decisions), "{words}");
}

#[test]
fn a_move_of_a_filed_child_shows_the_goal_of_the_unit_that_filed_it() {
    let world = World::of_two_goals();
    let parent = world.works_on(4, "Announce it");
    let child = world.works_on(51, "Draft the text");
    world.files(parent, child);
    let cursor = world.cursor();
    world.sticks(child, "it failed");
    assert_eq!(shown(&world.since(cursor)), ["Release on Fridays (#1)"]);
}

#[test]
fn a_renewed_claim_leaves_its_goal_unchanged_until_the_unit_really_moves() {
    let world = World::of_two_goals();
    let announced = world.works_on(4, "Announce it");
    let cursor = world.cursor();
    Tracker::new(&mut world.store())
        .renew(announced, 1, SignedDuration::from_mins(5), later(200))
        .unwrap();
    let renewed = world.since(cursor);
    assert!(renewed.cursor.transition > cursor.transition);
    assert_eq!((shown(&renewed).len(), unchanged(&renewed)), (0, 2));

    world.sticks(announced, "it failed");
    let moved = world.since(cursor);
    assert_eq!(shown(&moved), ["Release on Fridays (#1)"]);
    assert_eq!(unchanged(&moved), 1);
}

#[test]
fn an_issue_created_or_closed_after_the_list_was_read_shows_its_goal_once_a_newer_list_has_it() {
    let mut world = World::of_two_goals();
    let cursor = world.cursor();
    world.listing.read_at = later(1800);
    assert_eq!(shown(&world.since(cursor)).len(), 0);

    let before = world.listing.issues.clone();
    world.listing.issues[4].closed_at = Some(later(1));
    let closed = world.since(cursor);
    assert_eq!(shown(&closed), ["Tidy up (#9)"]);
    assert_eq!(shown(&world.since(closed.cursor)).len(), 0);

    world.listing.issues = before;
    let mut created = issue(5, "Thank them", None, Some((1, "Release on Fridays")));
    created.created_at = Some(later(1));
    world.listing.issues.push(created);
    assert_eq!(shown(&world.since(cursor)), ["Release on Fridays (#1)"]);
}

#[test]
fn a_kept_list_without_times_still_reports_but_since_a_cursor_asks_for_a_refresh() {
    let mut world = World::of_two_goals();
    let mut kept = serde_json::to_value(&world.listing).unwrap();
    for issue in kept["issues"].as_array_mut().unwrap() {
        let issue = issue.as_object_mut().unwrap();
        issue.remove("created_at").unwrap();
        issue.remove("closed_at").unwrap();
    }
    std::fs::write(world.dir.path().join(LISTING_FILE), kept.to_string()).unwrap();
    world.listing = Listing::kept(world.dir.path()).unwrap().unwrap();
    let cursor = world.cursor();
    let refused = world.tries(&holds_the_upload, Some(cursor)).unwrap_err();
    assert!(refused.to_string().contains("goals refresh"), "{refused}");
}
