#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use cost::Usage;
use experiments::{Closing, Design, Id, New, Records};
use goals::{
    Demonstrated, Fact, LISTING_FILE, Landed, Listed, Listing, MistakeName, OnRecord, Parent,
    Places, Remark, Report, Sources, TOLD_OWNER, report,
};
use lane::{OBSERVE_STEP, Said, SessionEnded, Transcript};
use regex::Regex;
use store::Store;
use tracing_subscriber::layer::SubscriberExt;
use tracker::{
    ADD_UNIT_STEP, AskedBy, Cursor, FencePullRequest, NewFence, NewQuestion, Outside,
    PULL_REQUEST_LANDED_STEP, QuestionOption,
};
use wf::{Holds, SignedDuration, Timestamp, Tracker, UnitId, Value, issue_key, json};

const REPO: &str = "o/r";
const PARTS: [(&str, &str); 6] = [
    ("What you asked for", "what_you_asked_for"),
    ("What you can do now", "what_you_can_do_now"),
    ("How we know", "how_we_know"),
    ("What remains uncertain", "what_remains_uncertain"),
    ("Decision needed", "decision_needed"),
    ("Picked without asking you", "picked_without_asking"),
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
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".wf")).unwrap();
        let world = World {
            dir,
            listing: Listing {
                read_at: now(),
                repo: String::from(REPO),
                limit: 100,
                issues,
            },
        };
        world.logging(|| {});
        world
    }

    fn logging(&self, log: impl FnOnce()) {
        let (layer, guard) = logdb::open(
            &self.state_dir().join("log.db"),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), log);
        drop(guard);
    }

    fn has_a_session(&self, unit: UnitId, attempt: u32, tokens: Option<[u64; 3]>) {
        let store = self.store();
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             SELECT ?1, ?2, 100 + count(*), 'session', '{}', 0 FROM effect",
            rusqlite::params![unit.0, attempt],
        )
        .unwrap();
        let effect = sql.last_insert_rowid();
        sql.execute(
            "UPDATE effect SET result = '{}', ended_at = 0 WHERE id = ?1",
            [effect],
        )
        .unwrap();
        let transcript = Transcript {
            input_tokens: tokens.map(|[input, _, _]| input),
            cached_input_tokens: tokens.map(|[_, cached, _]| cached),
            output_tokens: tokens.map(|[_, _, output]| output),
            ..Transcript::default()
        };
        self.logging(|| {
            lane::log_session_ended(&SessionEnded {
                unit,
                attempt,
                effect,
                job: jobs::JobId(effect),
                workspace: Path::new("/w"),
                submit_command: &[],
                said: &Said::Silent,
                transcript: &transcript,
            });
        });
    }

    fn is_handed_back_and_tried_again(&self, unit: UnitId) -> u32 {
        let mut store = self.store();
        let mut tracker = Tracker::new(&mut store);
        tracker.release(unit, 1, "try later", now()).unwrap();
        let claim = tracker
            .claim("lane", SignedDuration::from_mins(5), now())
            .unwrap()
            .unwrap();
        assert_eq!(claim.unit.id, unit);
        claim.attempt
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

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join(".wf")
    }

    fn places(&self) -> Places {
        Places::of(&self.state_dir(), Some(self.dir.path())).unwrap()
    }

    fn store(&self) -> Store {
        Store::open(&self.state_dir().join("state.db"), uuid::Uuid::nil()).unwrap()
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
        self.lands_at(unit, 1, number, pull_request);
        unit
    }

    fn lands_at(&self, unit: UnitId, attempt: u32, number: u64, pull_request: u64) {
        let mut store = self.store();
        let opened = FencePullRequest {
            number: pull_request,
            url: format!("https://github.test/{REPO}/pull/{pull_request}"),
        };
        Tracker::new(&mut store)
            .fence_opened(unit, attempt, &opened)
            .unwrap();
        drop(store);
        self.journals_landing(unit, attempt, &format!("landed-{number}"));
    }

    fn journals(&self, unit: UnitId, attempt: u32, kind: &str, input: &Value, result: &Value) {
        let store = self.store();
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (?1, ?2, (SELECT count(*) + 1 FROM effect WHERE unit = ?1 AND attempt = ?2), ?3, ?4, 0)",
            rusqlite::params![unit.0, attempt, kind, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?2, ended_at = 0 WHERE id = ?1",
            rusqlite::params![sql.last_insert_rowid(), result.to_string()],
        )
        .unwrap();
    }

    fn journals_landing(&self, unit: UnitId, attempt: u32, commit: &str) {
        self.journals(
            unit,
            attempt,
            PULL_REQUEST_LANDED_STEP,
            &json!({"commit": commit}),
            &json!(commit),
        );
    }

    fn observes(&self, unit: UnitId, attempt: u32, name: &str, value: &Value) {
        self.journals(
            unit,
            attempt,
            OBSERVE_STEP,
            &json!({"name": name}),
            &json!({"observed": "value", "value": value}),
        );
    }

    fn lands_and_is_done(&self, number: u64, title: &str, pull_request: u64) {
        let unit = self.lands(number, title, pull_request);
        Tracker::new(&mut self.store())
            .finish(unit, 1, "it landed", now())
            .unwrap();
    }

    fn is_seen(&self, goal: u64) {
        goals::see(&self.state_dir(), &self.listing, &[goal].into(), now()).unwrap();
    }

    fn is_corrected(&self, goal: u64, misunderstood: &str, wanted: Option<&str>) {
        let remark = Remark {
            misunderstood: misunderstood.to_owned(),
            wanted: wanted.map(str::to_owned),
            issue: None,
            mistake: None,
        };
        goals::correct(
            &self.state_dir(),
            &self.listing,
            goal,
            &[].into(),
            remark,
            MistakeName::InUse,
            now(),
        )
        .unwrap();
    }

    fn files(&self, parent: UnitId, child: UnitId) {
        self.journals(
            parent,
            1,
            ADD_UNIT_STEP,
            &json!({"key": "text"}),
            &json!({"unit": child, "filed": true}),
        );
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

    fn experiments(&self) -> Records {
        Records::of_checkout(self.dir.path())
    }

    fn tries(&self, name: &str, goal: &str, question: &str) -> Id {
        let new = New {
            name: name.to_owned(),
            question: question.to_owned(),
            goal: goal.parse().unwrap(),
            parent: None,
            targets: None,
        };
        self.experiments().create(&new).unwrap().id()
    }

    fn starts(&self, experiment: Id) {
        let design = Design {
            baseline: Some(String::from("no checklist")),
            change: Some(String::from("a checklist")),
            session_budget: Some(4),
            stop_rule: Some(String::from("after four sessions")),
            ..Design::default()
        };
        self.experiments().start(experiment, design).unwrap();
    }

    fn closes(&self, experiment: Id, outcome: &str, learned: &[&str]) {
        let closing = Closing {
            outcome: outcome.to_owned(),
            learned: learned.iter().map(|&text| text.to_owned()).collect(),
            uncertain: String::from("nothing"),
            next: String::from("nothing"),
        };
        self.experiments().close(experiment, &closing, &[]).unwrap();
    }

    fn was_written(&self, experiment: Id, at: Timestamp) {
        std::fs::File::open(self.experiments().path(experiment))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + at.as_duration().unsigned_abs())
            .unwrap();
    }

    fn reports(&self, active: &dyn Fn(&str) -> Holds) -> Report {
        self.read(active, None).unwrap()
    }

    fn since(&self, cursor: Cursor) -> Report {
        self.read(&holds_the_upload, Some(cursor)).unwrap()
    }

    fn cursor(&self) -> Cursor {
        self.reports(&holds_the_upload).cursor
    }

    fn read(
        &self,
        active: &dyn Fn(&str) -> Holds,
        since: Option<Cursor>,
    ) -> wf::anyhow::Result<Report> {
        let experiments = OnRecord::in_checkout(self.dir.path()).map_err(|error| error.to_string());
        report(
            &self.state_dir(),
            "factory",
            &self.places(),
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
            experiments.as_ref().map_err(String::as_str),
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
fn each_goal_holds_its_six_parts_in_order_in_words_and_json() {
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
        "What you can do now\n- Sign the archive (#2): landed, the run does not have it yet\n  Try: nothing recorded\n- Upload the archive (#3): active, the run has it\n  Try: nothing recorded"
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
        "What you asked for\nTidy up (#9)\nDust gathers.\n\nWhat you can do now\nNothing yet\n\nHow we know\nNothing to show yet\n\nWhat remains uncertain\n- Tidy up (#9): proposed\n\nDecision needed\nNone\n\nPicked without asking you\nNothing has landed yet"
    );

    let shown = json_of(&report);
    for goal in shown["goals"].as_array().unwrap() {
        let keys: Vec<&str> = goal
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let (owner, rest) = keys.split_at(3);
        assert_eq!(owner, ["view", "group", "corrections"]);
        let parts = PARTS.iter().map(|(_, key)| *key);
        assert_eq!(rest, parts.chain(["usage"]).collect::<Vec<_>>());
    }
    let first = &shown["goals"][0];
    assert_eq!(
        first["how_we_know"]["issues"][1],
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
            &world.state_dir(),
            "factory",
            &world.places(),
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
            Ok(&OnRecord::in_checkout(world.dir.path()).unwrap()),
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

fn the_goals_of(words: &str) -> &str {
    let (_, from_the_goals) = words.split_once("\nGoals of ").unwrap();
    let (goals, _) = from_the_goals.rsplit_once("\n\n--------\n").unwrap();
    goals.split_once('\n').unwrap().1
}

#[test]
fn goals_stand_in_three_groups_by_what_the_owner_made_of_them() {
    let mut world = World::of_two_goals();
    let never = issue(7, "Mend the gate", Some("It creaks."), None);
    world.listing.issues.push(never);
    world.lands_and_is_done(2, "Sign the archive", 12);
    world.lands_and_is_done(3, "Upload the archive", 13);
    world.is_seen(1);
    world.is_corrected(
        9,
        "\nDust is  not the point, #2 is\nand more",
        Some("Fewer files\nand more"),
    );

    let report = world.reports(&holds_the_upload);
    assert_eq!(
        the_goals_of(&report.human()),
        "
== Goals you corrected ==

--------

Tidy up (#9)

What was misunderstood
Dust is not the point, Sign the archive (#2) is

What you wanted
Fewer files

What landed since
Nothing has landed since

== Goals you have not seen yet ==

--------

What you asked for
Mend the gate (#7)
It creaks.

What you can do now
Nothing yet

How we know
Nothing to show yet

What remains uncertain
- Mend the gate (#7): proposed

Decision needed
None

Picked without asking you
Nothing has landed yet

== Goals you have seen ==
- Release on Fridays (#1): 2 landed, 1 of them active"
    );
    let shown = json_of(&report);
    let told = |goal: usize, field: &str| shown["goals"][goal][field].clone();
    assert_eq!(
        [0, 1, 2].map(|goal| (told(goal, "view"), told(goal, "group"))),
        ["corrected", "not_seen", "seen"].map(|name| (json!(name), json!(name)))
    );
    assert_eq!(
        told(0, "corrections"),
        json!([{
            "at": now().to_string(),
            "misunderstood": "Dust is not the point, Sign the archive (#2) is",
            "wanted": "Fewer files",
            "landed_since": []
        }])
    );
    assert_eq!(
        told(2, "how_we_know")["issues"].as_array().unwrap().len(),
        2
    );
}

#[test]
fn a_correction_names_only_what_landed_after_it_and_stays_first_once_something_has() {
    let world = World::of_two_goals();
    world.lands_and_is_done(2, "Sign the archive", 12);
    world.is_corrected(1, "Not Fridays", None);
    world.lands_and_is_done(3, "Upload the archive", 13);
    world.is_corrected(1, "Not Mondays", None);
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    assert!(
        the_goals_of(&words).starts_with(
            "
== Goals you corrected ==

--------

Release on Fridays (#1)

What was misunderstood
Not Fridays

What you wanted
Not said

What landed since
- Upload the archive (#3): active, the run has it
  Try: nothing recorded

What was misunderstood
Not Mondays

What you wanted
Not said

What landed since
Nothing has landed since

Picked without asking you
- Upload the archive (#3): not recorded
- Sign the archive (#2): not recorded

== Goals you have not seen yet =="
        ),
        "{words}"
    );

    world.lands_and_is_done(4, "Announce it", 14);
    let shown = json_of(&world.reports(&holds_the_upload));
    let goal = &shown["goals"][0];
    assert_eq!(
        (&goal["view"], &goal["group"]),
        (&json!("not_seen"), &json!("corrected"))
    );
    let landed = |nth: usize| -> Vec<Value> {
        let landed = goal["corrections"][nth]["landed_since"].as_array().unwrap();
        landed
            .iter()
            .map(|works| works["issue"]["id"].clone())
            .collect()
    };
    assert_eq!(landed(0), [json!("#3"), json!("#4")]);
    assert_eq!(landed(1), [json!("#4")]);

    world.is_seen(1);
    let shown = json_of(&world.reports(&holds_the_upload));
    assert_eq!(shown["goals"][1]["group"], json!("seen"));
    assert_eq!(shown["goals"][1]["corrections"], json!([]));
}

#[test]
fn a_goal_not_shown_in_full_still_names_what_is_open_and_what_nothing_can_tell() {
    let world = World::of_two_goals();
    world.lands_and_is_done(2, "Sign the archive", 12);
    let announced = world.works_on(4, "Announce it");
    world.asks(announced, Some("release-day"), "Which day?");
    world.sticks(announced, "it failed");
    let tidied = world.works_on(9, "Tidy up");
    world.asks(tidied, None, "Which room?");
    world.is_seen(1);
    world.is_corrected(9, "Dust is not the point", None);

    let words = world
        .reports(&|_| Holds::CannotTell {
            why: String::from("no run is open"),
        })
        .human();
    assert!(
        words.contains("\nWhat still waits on you\n- decision needed: Which room? (q:2)\n"),
        "{words}"
    );
    let seen = format!(
        "- Release on Fridays (#1): 1 landed, 0 of them active; state unknown for 1; decision needed: Which day? (q:release-day); stuck: Announce it (unit {announced})"
    );
    assert_eq!(
        the_goals_of(&words).lines().last(),
        Some(seen.as_str()),
        "{words}"
    );
}

fn told(command: &str, scope: &Value) -> Value {
    json!({"try": command, "shows": format!("It shows {command}."), "scope": scope})
}

fn can_do(report: &Report) -> Value {
    json_of(report)["goals"][0]["what_you_can_do_now"].clone()
}

#[test]
fn a_landed_issue_shows_what_to_try_and_where_it_departs_from_the_request() {
    let world = World::of_two_goals();
    let signed = world.works_on(2, "Sign the archive");
    let narrower = json!({"narrower": {"left_out": "the key of #3"}});
    world.observes(signed, 1, TOLD_OWNER, &told("sign --draft", &narrower));
    world.observes(signed, 1, TOLD_OWNER, &told("sign '#3'  --all", &narrower));
    world.observes(signed, 1, "changed", &json!(["src/lib.rs"]));
    world.journals_landing(signed, 1, "landed-2");
    let uploaded = world.works_on(3, "Upload the archive");
    let wider = json!({"wider": {"added": "a progress bar"}});
    world.observes(uploaded, 1, TOLD_OWNER, &told("upload", &wider));
    world.journals_landing(uploaded, 1, "landed-3");
    let announced = world.works_on(4, "Announce it");
    world.observes(
        announced,
        1,
        TOLD_OWNER,
        &told("announce", &json!("as_asked")),
    );
    world.journals_landing(announced, 1, "landed-4");
    let report = world.reports(&holds_the_upload);

    let words = report.human();
    let parts = parts_of(goals_in(&words)[0]);
    assert_eq!(
        parts[1].trim(),
        "What you can do now\n- Sign the archive (#2): landed, the run does not have it yet\n  Try: sign '#3'  --all\n  Shows: It shows sign 'Upload the archive (#3)' --all.\n- Upload the archive (#3): active, the run has it\n  Try: upload\n  Shows: It shows upload.\n- Announce what Sign the archive (#2) signed (#4): landed, the run does not have it yet\n  Try: announce\n  Shows: It shows announce."
    );
    assert_eq!(
        parts[3].trim(),
        "What remains uncertain\n- Release on Fridays (#1): proposed\n- Sign the archive (#2): narrower than asked. Left out: the key of Upload the archive (#3)\n- Upload the archive (#3): wider than asked. Added: a progress bar"
    );
    let digest = report.digest("factory").text;
    let line = "- Release on Fridays (#1): 3 of 4 issues landed, 1 active. Uncertain: Sign the archive (#2): narrower than asked. Left out: the key of Upload the archive (#3)";
    assert!(digest.lines().any(|said| said == line), "{digest}");

    let shown = can_do(&report);
    assert_eq!(
        shown[0]["recorded"],
        json!({
            "try": "sign '#3'  --all",
            "shows": "It shows sign 'Upload the archive (#3)' --all.",
            "scope": "narrower",
            "left_out": "the key of Upload the archive (#3)"
        })
    );
    assert_eq!(
        shown[1]["recorded"],
        json!({"try": "upload", "shows": "It shows upload.", "scope": "wider", "added": "a progress bar"})
    );
    assert_eq!(
        shown[2]["recorded"],
        json!({"try": "announce", "shows": "It shows announce.", "scope": "as_asked"})
    );
    assert_eq!(
        json_of(&report)["goals"][0]["what_remains_uncertain"]["not_as_asked"],
        json!([
            {
                "issue": {"title": "Sign the archive", "id": "#2"},
                "scope": "narrower",
                "left_out": "the key of Upload the archive (#3)"
            },
            {
                "issue": {"title": "Upload the archive", "id": "#3"},
                "scope": "wider",
                "added": "a progress bar"
            }
        ])
    );
}

#[test]
fn what_landed_since_a_correction_says_what_to_try_and_all_the_goal_does_not_show_elsewhere() {
    let world = World::of_two_goals();
    world.is_corrected(1, "Not Fridays", None);
    let narrower = json!({"narrower": {"left_out": "the key"}});
    let recordings = [
        (2, "Sign the archive", told("sign", &narrower)),
        (3, "Upload the archive", told("upload", &json!("as_asked"))),
        (4, "Announce it", json!("quoted transcript")),
    ];
    for (number, title, recording) in recordings {
        let unit = world.works_on(number, title);
        world.observes(unit, 1, TOLD_OWNER, &recording);
        world.journals_landing(unit, 1, &format!("landed-{number}"));
        Tracker::new(&mut world.store())
            .finish(unit, 1, "it landed", now())
            .unwrap();
    }
    let report = world.reports(&|commit| match commit {
        "landed-4" => Holds::CannotTell {
            why: String::from("no run is open"),
        },
        other => holds_the_upload(other),
    });
    let words = report.human();
    let unreadable = "the journal holds a reading of a shape this program does not read";
    let expected = format!(
        "
What landed since
- Sign the archive (#2): landed, the run does not have it yet
  Try: sign
  Shows: It shows sign.
  Scope: narrower than asked. Left out: the key
- Upload the archive (#3): active, the run has it
  Try: upload
  Shows: It shows upload.
- Announce what Sign the archive (#2) signed (#4): recorded as landed, but its state now is unknown
  Try: cannot tell. {unreadable}"
    );
    assert!(words.contains(&expected), "{words}");
    let goal = &json_of(&report)["goals"][0];
    let since = &goal["corrections"][0]["landed_since"];
    assert_eq!(since[0], goal["what_you_can_do_now"][0]);
    assert_eq!(since[0]["recorded"]["scope"], "narrower");
    assert_eq!(since[2].get("recorded"), Some(&Value::Null));
    let unknown = goal["what_remains_uncertain"]["unknown"]
        .as_array()
        .unwrap();
    assert!(
        unknown.iter().any(|unsure| unsure["about"]["id"] == "#4"
            && unsure["what"] == "what its session recorded to try and what it picked"),
        "{unknown:?}"
    );
}

#[test]
fn a_recording_shows_one_line_and_no_path_of_the_machine() {
    let world = World::of_two_goals();
    let signed = world.works_on(2, "Sign the archive");
    let tree = world.state_dir().join(format!("work/unit-{signed}-a1"));
    let line = |what: &str| {
        format!(
            "{what}  {}/src/a.rs /home/ada/{what}\nsecond line",
            tree.display()
        )
    };
    let recorded = json!({
        "try": line("sign"),
        "shows": line("signed"),
        "scope": {"narrower": {"left_out": line("key")}}
    });
    world.observes(signed, 1, TOLD_OWNER, &recorded);
    world.journals_landing(signed, 1, "landed-2");
    let report = world.reports(&holds_the_upload);
    assert_eq!(
        can_do(&report)[0]["recorded"],
        json!({
            "try": "sign  src/a.rs [path outside the checkout]",
            "shows": "signed src/a.rs [path outside the checkout]",
            "scope": "narrower",
            "left_out": "key src/a.rs [path outside the checkout]"
        })
    );
    for said in [report.human(), json_of(&report).to_string()] {
        for hidden in ["/home/", "second line", &tree.display().to_string()] {
            assert!(!said.contains(hidden), "{hidden:?}: {said}");
        }
    }
}

#[test]
fn only_the_attempt_that_landed_says_what_to_try() {
    let narrower = json!({"narrower": {"left_out": "the key"}});
    let handed_back = told("sign --draft", &narrower);
    for recorded_by_the_second in [None, Some(Value::Null)] {
        let world = World::of_two_goals();
        let signed = world.works_on(2, "Sign the archive");
        world.observes(signed, 1, TOLD_OWNER, &handed_back);
        if let Some(nothing) = &recorded_by_the_second {
            world.observes(signed, 2, TOLD_OWNER, nothing);
        }
        world.journals_landing(signed, 2, "landed-2");
        let report = world.reports(&holds_the_upload);
        let words = report.human();
        assert!(
            words.contains("does not have it yet\n  Try: nothing recorded\n"),
            "{words}"
        );
        assert!(!words.contains("sign --draft"), "{words}");
        assert!(!words.contains("narrower"), "{words}");
        assert_eq!(can_do(&report)[0].get("recorded"), Some(&Value::Null));
    }

    let world = World::of_two_goals();
    let signed = world.works_on(2, "Sign the archive");
    world.journals_landing(signed, 1, "landed-2");
    world.observes(signed, 2, TOLD_OWNER, &handed_back);
    let words = world.reports(&holds_the_upload).human();
    assert!(words.contains("  Try: nothing recorded\n"), "{words}");
    assert!(!words.contains("sign --draft"), "{words}");
}

#[test]
fn an_issue_that_has_not_landed_shows_no_command() {
    let world = World::of_two_goals();
    let signed = world.works_on(2, "Sign the archive");
    let narrower = json!({"narrower": {"left_out": "the key"}});
    world.observes(signed, 1, TOLD_OWNER, &told("sign --draft", &narrower));
    let report = world.reports(&holds_the_upload);
    let (words, shown) = (report.human(), json_of(&report).to_string());
    for said in [&words, &shown] {
        assert!(!said.contains("sign --draft"), "{said}");
        assert!(!said.contains("the key"), "{said}");
    }
    assert!(words.contains("- Sign the archive (#2): demonstrated, not landed"));
}

#[test]
fn a_recording_that_cannot_be_read_is_uncertain_and_not_called_missing() {
    let world = World::of_two_goals();
    let signed = world.works_on(2, "Sign the archive");
    world.observes(signed, 1, TOLD_OWNER, &json!("quoted transcript"));
    world.journals_landing(signed, 1, "landed-2");
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let parts = parts_of(goals_in(&words)[0]);
    assert!(
        parts[1].contains("  Try: cannot tell, see What remains uncertain"),
        "{words}"
    );
    assert!(
        parts[3].contains(
            "- Sign the archive (#2): cannot tell what its session recorded to try and what it picked. the journal holds a reading of a shape this program does not read"
        ),
        "{words}"
    );
    assert!(!words.contains("quoted transcript"), "{words}");
    assert_eq!(can_do(&report)[0].get("recorded"), Some(&Value::Null));
}

fn told_with(picked: &Value) -> Value {
    let mut recorded = told("sign", &json!("as_asked"));
    recorded["picked"] = picked.clone();
    recorded
}

fn picks_of(report: &Report) -> Value {
    json_of(report)["goals"][0]["picked_without_asking"].clone()
}

#[test]
fn the_picks_of_every_landed_issue_stand_under_its_title_with_the_last_landed_first() {
    let world = World::of_two_goals();
    let pick = |what: &str, other: &str| json!({"what": what, "other_choice": other});
    let announced = world.works_on(4, "Announce it");
    let uploaded = world.works_on(3, "Upload the archive");
    let signed = world.works_on(2, "Sign the archive");
    for (unit, number, picked) in [
        (
            uploaded,
            3,
            json!([
                pick("a failed upload is tried twice", "it is tried once"),
                pick("the archive of #2 goes first", "they go together")
            ]),
        ),
        (announced, 4, json!([])),
        (signed, 2, json!([pick("a key is asked for", "none is")])),
    ] {
        world.observes(unit, 1, TOLD_OWNER, &told_with(&picked));
        world.journals_landing(unit, 1, &format!("landed-{number}"));
    }

    let listed = "Picked without asking you
- Sign the archive (#2)
  - a key is asked for (the other choice: none is)
- Announce what Sign the archive (#2) signed (#4): nothing
- Upload the archive (#3)
  - a failed upload is tried twice (the other choice: it is tried once)
  - the archive of Sign the archive (#2) goes first (the other choice: they go together)";
    let no_run = |_: &str| Holds::CannotTell {
        why: String::from("no run is open"),
    };
    for report in [world.reports(&holds_the_upload), world.reports(&no_run)] {
        let words = report.human();
        assert_eq!(parts_of(goals_in(&words)[0])[5].trim(), listed);
        assert_eq!(
            picks_of(&report),
            json!([
                {
                    "issue": {"title": "Sign the archive", "id": "#2"},
                    "picked": [pick("a key is asked for", "none is")]
                },
                {
                    "issue": {"title": "Announce what Sign the archive (#2) signed", "id": "#4"},
                    "picked": []
                },
                {
                    "issue": {"title": "Upload the archive", "id": "#3"},
                    "picked": [
                        pick("a failed upload is tried twice", "it is tried once"),
                        pick("the archive of Sign the archive (#2) goes first", "they go together")
                    ]
                }
            ])
        );
    }

    world.is_corrected(1, "Not Fridays", None);
    let words = world.reports(&holds_the_upload).human();
    let corrected = format!("\nNothing has landed since\n\n{listed}\n");
    assert!(words.contains(&corrected), "{words}");
}

#[test]
fn a_landing_without_a_list_of_picks_is_not_recorded_and_never_nothing() {
    let world = World::of_two_goals();
    let before = world.works_on(2, "Sign the archive");
    world.observes(before, 1, TOLD_OWNER, &told("sign", &json!("as_asked")));
    let silent = world.works_on(3, "Upload the archive");
    let unreadable = world.works_on(4, "Announce it");
    world.observes(unreadable, 1, TOLD_OWNER, &json!("quoted transcript"));
    for (unit, number) in [(before, 2), (silent, 3), (unreadable, 4)] {
        world.journals_landing(unit, 1, &format!("landed-{number}"));
    }
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    assert_eq!(
        parts_of(goals_in(&words)[0])[5].trim(),
        "Picked without asking you\n- Announce what Sign the archive (#2) signed (#4): cannot tell. the journal holds a reading of a shape this program does not read\n- Upload the archive (#3): not recorded\n- Sign the archive (#2): not recorded"
    );
    for issue in picks_of(&report).as_array().unwrap() {
        assert_eq!(issue.get("picked"), Some(&Value::Null), "{issue}");
    }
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

== Goals you have not seen yet ==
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
            "experiments_without_a_goal",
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
        "Nothing needs the owner: no question is open and no unit is stuck\n\nGoals of o/r, by the issue list read at {}\n\n== Goals you have not seen yet ==\n\n--------\n",
        now()
    );
    assert!(words.starts_with(&expected), "{words}");
    assert_eq!(
        json_of(&report)["needs_the_owner"],
        json!({"questions": [], "stuck": []})
    );
}

const DIGEST_BOUND: usize = 4000;

fn many_goals(count: u64) -> Vec<Listed> {
    (1..=count)
        .map(|number| {
            let title = format!("Größer {}", "wider ".repeat(number as usize % 7));
            issue(number, title.trim_end(), None, None)
        })
        .collect()
}

fn goal_lines(goals: &[Listed]) -> Vec<String> {
    goals
        .iter()
        .map(|goal| {
            format!(
                "- {} (#{}): 0 of 1 issue landed, 0 active. Uncertain: proposed",
                goal.title.as_ref().unwrap(),
                goal.number
            )
        })
        .collect()
}

impl World {
    fn of_many_goals(count: u64) -> World {
        let mut world = World::with(many_goals(count));
        world.listing.limit = 1000;
        world
    }

    fn offers(&self, title: &str, options: &[QuestionOption]) {
        let question = NewQuestion {
            title,
            options,
            ..NewQuestion::default()
        };
        Tracker::new(&mut self.store())
            .add_question(&question, now())
            .unwrap();
    }
}

fn day_options() -> [QuestionOption; 2] {
    [
        option("friday", "On Friday", "It goes out with the release"),
        option("monday", "On Monday", "It waits"),
    ]
}

#[test]
fn a_digest_of_two_hundred_goals_drops_whole_goals_from_the_end_and_counts_them() {
    let world = World::of_many_goals(200);
    world.offers("Which day?", &day_options());
    world.offers("What may it cost?", &[]);
    let digest = world.reports(&holds_the_upload).digest("factory");
    let text = &digest.text;
    assert!(text.chars().count() <= DIGEST_BOUND, "{text}");
    assert!(
        text.starts_with(
            r#"Needs the owner: 2 open questions
- Which day? (q:1)
  friday: On Friday
  monday: On Monday
  `factory tracker answer q:1 OPTION --note "Chosen"`
- What may it cost? (q:2)
  `factory tracker answer q:2 --note ""`

Goals of o/r"#
        ),
        "{text}"
    );

    let whole = goal_lines(&world.listing.issues);
    let shown: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("- Größer"))
        .collect();
    assert_eq!(shown, whole[..shown.len()], "Each line is whole");
    let left_out = 200 - shown.len();
    assert_eq!(digest.goals_left_out, left_out);
    let last = format!("Left out: {left_out} goals. `factory goals report` shows everything");
    assert_eq!(text.lines().last(), Some(last.as_str()));
    let next = &whole[shown.len()];
    assert!(
        text.chars().count() + next.chars().count() + 1 > DIGEST_BOUND,
        "There was room for {next:?}: {text}"
    );
}

#[test]
fn a_digest_of_forty_questions_drops_their_options_and_keeps_every_title_and_command() {
    let world = World::of_many_goals(3);
    for number in 1..=40 {
        world.offers(&format!("Which day for {number}?"), &day_options());
    }
    let digest = world.reports(&holds_the_upload).digest("factory");
    let text = &digest.text;
    assert!(text.chars().count() <= DIGEST_BOUND, "{text}");
    for number in 1..=40 {
        let asked = format!(
            "- Which day for {number}? (q:{number})\n  `factory tracker answer q:{number} OPTION --note \"Chosen\"`\n"
        );
        assert!(text.contains(&asked), "{asked:?}: {text}");
    }
    for gone in ["On Friday", "friday", "On Monday", "monday"] {
        assert!(!text.contains(gone), "{gone:?}: {text}");
    }
    assert!(digest.options_left_out);
    let last = text.lines().last().unwrap();
    assert!(
        last.starts_with("Left out: the options of 40 questions"),
        "{last}"
    );
}

#[test]
fn questions_that_pass_the_bound_by_themselves_are_all_in_the_digest() {
    let world = World::of_many_goals(3);
    let stuck = world.works_on(1, "Stray");
    world.sticks(stuck, "it strayed");
    for number in 1..=90 {
        world.offers(&format!("Which day for {number}?"), &day_options());
    }
    let digest = world.reports(&holds_the_upload).digest("factory");
    assert_eq!(digest.text.matches("- Which day for ").count(), 90);
    assert_eq!(digest.text.matches("`factory tracker answer ").count(), 90);
    assert_eq!(
        digest.text.lines().last(),
        Some(
            "Left out: the options of 90 questions, 1 stuck unit, 3 goals. `factory goals report` shows everything"
        )
    );
}

#[test]
fn stuck_units_past_the_bound_are_counted_and_no_question_loses_its_options_for_them() {
    let world = World::of_many_goals(60);
    world.offers("Which day?", &day_options());
    for number in 1..=60 {
        let unit = world.works_on(number, &format!("Work {number}"));
        world.sticks(unit, &"it failed again ".repeat(8));
    }
    let digest = world.reports(&holds_the_upload).digest("factory");
    let text = &digest.text;
    assert!(text.chars().count() <= DIGEST_BOUND, "{text}");
    assert!(text.contains("  friday: On Friday\n"), "{text}");
    let shown = text.matches(": stuck. ").count();
    assert_eq!(text.matches("`factory tracker requeue ").count(), shown);
    assert!(0 < shown && shown < 60, "{text}");
    assert_eq!(
        (digest.stuck_left_out, digest.goals_left_out),
        (60 - shown, 60)
    );
    let last = format!(
        "Left out: {} stuck units, 60 goals. `factory goals report` shows everything",
        60 - shown
    );
    assert_eq!(text.lines().last(), Some(last.as_str()));
}

#[test]
fn a_digest_with_room_for_every_goal_has_a_line_for_each_and_counts_none_left_out() {
    let friday = Some((1, "Release on Fridays"));
    let world = World::with(vec![
        issue(1, "Release on Fridays", Some("Users wait."), None),
        issue(2, "Sign the archive", None, friday),
        issue(3, "Upload the archive", None, friday),
        issue(4, "Announce it", None, friday),
        issue(5, "Tidy up", None, None),
        issue(6, "Paint it", None, None),
    ]);
    world.lands(2, "Sign the archive", 12);
    world.lands(3, "Upload the archive", 13);
    world.lands(6, "Paint it", 16);
    let announced = world.works_on(4, "Announce it");
    world.sticks(announced, "it failed\nthe whole log follows");
    let digest = world
        .reports(&|commit| match commit {
            "landed-2" => Holds::CannotTell {
                why: String::from("the copy is gone"),
            },
            _ => Holds::Held,
        })
        .digest("factory");
    assert_eq!(
        digest.text,
        format!(
            "Needs the owner: 1 stuck unit
- Announce it (unit {announced}): stuck. it failed
  `factory tracker requeue {announced}`

Goals of o/r, by the issue list read at {}
- Release on Fridays (#1): 2 of 4 issues landed, 1 active, 1 may be active. Uncertain: Sign the archive (#2): unknown, though landed-2 is on origin/main
- Tidy up (#5): 0 of 1 issue landed, 0 active. Uncertain: proposed
- Paint it (#6): 1 of 1 issue landed, 1 active. Nothing uncertain",
            now()
        )
    );
    assert_eq!((digest.stuck_left_out, digest.goals_left_out), (0, 0));
    assert!(!digest.options_left_out);
}

#[test]
fn a_digest_keeps_the_goals_the_owner_corrected_and_drops_the_ones_they_have_seen_first() {
    let world = World::of_many_goals(200);
    world.is_seen(1);
    world.is_corrected(200, "Not that wide", None);
    let digest = world.reports(&holds_the_upload).digest("factory");
    let whole = goal_lines(&world.listing.issues);
    let shown: Vec<&str> = digest
        .text
        .lines()
        .filter(|line| line.starts_with("- Größer"))
        .collect();
    assert_eq!(shown[..2], [whole[199].as_str(), &whole[1]]);
    assert!(!shown.contains(&whole[0].as_str()), "{}", digest.text);
    assert_eq!(digest.goals_left_out, 200 - shown.len());
}

#[test]
fn an_open_experiment_is_the_first_uncertain_point_of_a_goal_with_no_other_issue() {
    let world = World::of_two_goals();
    world.tries("Broom", "#9", "Does it reach the corners?");
    let digest = world.reports(&holds_the_upload).digest("factory");
    let line = "- Tidy up (#9): 0 of 1 issue landed, 0 active. Uncertain: Broom (E-001): experiment open. Does it reach the corners?";
    assert_eq!(digest.text.lines().last(), Some(line));
}

const OF_NO_GOAL: &str = "Experiments that name no goal in the list";

#[test]
fn a_closed_experiment_is_a_result_of_its_goal_whatever_its_outcome() {
    let world = World::of_two_goals();
    let outcomes = ["supported", "refuted", "inconclusive", "abandoned"];
    for outcome in outcomes {
        let name = format!("Checklist {outcome}");
        let tried = world.tries(&name, "#1", "Does a checklist help?");
        let learned = format!("It was {outcome} for #2");
        world.closes(tried, outcome, &[&learned, "The second finding"]);
    }
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let parts = parts_of(goals_in(&words)[0]);
    let expected: Vec<String> = (1..)
        .zip(outcomes)
        .map(|(nth, outcome)| {
            format!(
                "- Checklist {outcome} (E-00{nth}): experiment {outcome}. It was {outcome} for Sign the archive (#2)"
            )
        })
        .collect();
    assert_eq!(
        parts[2].trim(),
        format!("How we know\n{}", expected.join("\n"))
    );
    assert!(!parts[3].contains("Checklist"), "{words}");
    assert!(!words.contains("The second finding"), "{words}");
    let known = &json_of(&report)["goals"][0]["how_we_know"];
    assert_eq!(known["issues"], json!([]));
    assert_eq!(
        known["experiments"][1],
        json!({
            "experiment": {"title": "Checklist refuted", "id": "E-002"},
            "outcome": "refuted",
            "learned": "It was refuted for Sign the archive (#2)"
        })
    );
    assert_eq!(known["experiments"].as_array().unwrap().len(), 4);
}

#[test]
fn an_experiment_without_a_result_is_uncertain_with_its_question() {
    let world = World::of_two_goals();
    world.tries("Two readers", "O/R#1", "Do two readers find more?");
    let running = world.tries("Checklist", "#1", "Does it beat E-001 and E-999?");
    world.starts(running);
    let reopened = world.tries("Louder reminder", "#1", "Is it heard?");
    world.closes(reopened, "refuted", &["It was not"]);
    world.experiments().reopen(reopened, "It was").unwrap();
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let parts = parts_of(goals_in(&words)[0]);
    assert!(parts[2].contains("Nothing to show yet"), "{words}");
    let asked: Vec<&str> = parts[3]
        .lines()
        .filter(|line| line.contains(": experiment "))
        .collect();
    assert_eq!(
        asked,
        [
            "- Two readers (E-001): experiment open. Do two readers find more?",
            "- Checklist (E-002): experiment running. Does it beat Two readers (E-001) and An experiment not on record here (E-999)?",
            "- Louder reminder (E-003): experiment open. Is it heard?",
        ]
    );
    assert_eq!(
        json_of(&report)["goals"][0]["what_remains_uncertain"]["experiments"][0],
        json!({
            "experiment": {"title": "Two readers", "id": "E-001"},
            "state": "open",
            "question": "Do two readers find more?"
        })
    );
}

#[test]
fn an_experiment_that_names_no_known_goal_is_told_after_the_goals_and_only_there() {
    let mut world = World::of_two_goals();
    let elsewhere = Parent {
        number: 7,
        url: String::from("https://github.test/x/y/issues/7"),
        title: Some(String::from("Ship it all")),
    };
    world.listing.issues[4].parent = Some(elsewhere);
    world.tries("Of the other repo's goal", "x/y#7", "Is it there?");
    world.tries("Of a number here", "#7", "Is seven a goal here?");
    let refuted = world.tries("Of another repo", "x/y#1", "Is it theirs?");
    world.closes(refuted, "refuted", &["It is not"]);
    world.tries("Of an issue", "#2", "Is an issue a goal?");
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let chunks = goals_in(&words);
    assert_eq!(chunks.len(), 3, "{words}");
    let uncertain = parts_of(chunks[1])[3];
    assert!(
        uncertain.contains("- Of the other repo's goal (E-001): experiment open. Is it there?"),
        "{words}"
    );
    assert!(!chunks[0].contains("(E-"), "{words}");
    assert_eq!(chunks[1].matches("(E-").count(), 1, "{words}");
    assert_eq!(
        chunks[2].trim(),
        format!(
            "{OF_NO_GOAL}\n- Of another repo (E-003): experiment refuted. It is not\n- Of a number here (E-002): experiment open. Is seven a goal here?\n- Of an issue (E-004): experiment open. Is an issue a goal?"
        )
    );
    let shown = &json_of(&report)["experiments_without_a_goal"];
    let ids = |list: &str| -> Vec<Value> {
        let entries = shown[list].as_array().unwrap();
        entries
            .iter()
            .map(|entry| entry["experiment"]["id"].clone())
            .collect()
    };
    assert_eq!(ids("how_we_know"), ["E-003"]);
    assert_eq!(ids("what_remains_uncertain"), ["E-002", "E-004"]);
}

#[test]
fn a_goal_without_an_experiment_says_nothing_of_experiments() {
    let world = World::of_two_goals();
    world.tries("Checklist", "#1", "Does it help?");
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let goals = goals_in(&words);
    assert_eq!(goals.len(), 2, "{words}");
    assert!(goals[0].contains("experiment"), "{words}");
    assert!(!goals[1].to_lowercase().contains("experiment"), "{words}");
    let tidy = &json_of(&report)["goals"][1];
    assert_eq!(tidy["how_we_know"]["experiments"], json!([]));
    assert_eq!(tidy["what_remains_uncertain"]["experiments"], json!([]));
}

#[test]
fn records_that_cannot_be_read_leave_every_goal_uncertain_with_the_readers_own_words() {
    let world = World::of_two_goals();
    let torn = world.tries("Checklist", "#1", "Does it help?");
    let running = world.tries("Two readers", "#1", "Do two readers find more?");
    world.starts(running);
    let is_told = |expected: &str| {
        let report = world.reports(&holds_the_upload);
        let words = report.human();
        let goals = goals_in(&words);
        let names = ["Release on Fridays (#1)", "Tidy up (#9)"];
        assert_eq!(goals.len(), names.len(), "{words}");
        for (nth, name) in names.into_iter().enumerate() {
            let line = format!("- {name}: cannot tell which experiments it has. {expected}");
            assert!(parts_of(goals[nth])[3].contains(&line), "{line}: {words}");
            let unknown = &json_of(&report)["goals"][nth]["what_remains_uncertain"]["unknown"];
            let why = unknown[0]["why"].as_str().unwrap();
            assert!(why.starts_with(expected), "{why}");
            assert!(!why.contains("not on record here"), "{why}");
        }
        assert!(!words.contains(OF_NO_GOAL), "{words}");
        report
    };

    let design = world.experiments().path(running);
    let as_started = std::fs::read_to_string(&design).unwrap();
    let changed = as_started.replace("no checklist", "a short checklist");
    assert_ne!(changed, as_started);
    std::fs::write(&design, changed).unwrap();
    let report = is_told(
        "Two readers (E-002) is running, but its design is not the one it started with: its question, ",
    );
    let shown = json_of(&report);
    let why = &shown["goals"][0]["what_remains_uncertain"]["unknown"][0]["why"];
    let why = why.as_str().unwrap();
    assert!(
        why.contains(" in experiments/E-002.toml no longer"),
        "{why}"
    );
    assert!(why.contains("run experiment reopen E-002 with"), "{why}");

    std::fs::write(&design, as_started).unwrap();
    std::fs::write(world.experiments().path(torn), "id = ").unwrap();
    is_told(
        "experiments/E-001.toml is not an experiment record: correct it where the message points, adding a key it lacks",
    );
}

#[test]
fn an_experiment_id_in_a_path_or_file_name_is_left_as_it_is() {
    let world = World::of_two_goals();
    world.tries("Checklist", "#9", "Does it help?");
    world.tries("Two readers", "#9", "Do two find more?");
    for (learned, told) in [
        (
            "Correct experiments/E-001.toml:3, E-001.toml or notes-E-001.md.",
            "Correct experiments/E-001.toml:3, E-001.toml or notes-E-001.md.",
        ),
        (
            "See https://o.test/blob/main/experiments/E-001.toml and trials/E-001/a",
            "See https://o.test/blob/main/experiments/E-001.toml and trials/E-001/a",
        ),
        (
            "It is like E-001. So is \"E-002\".",
            "It is like Checklist (E-001). So is \"Two readers (E-002)\".",
        ),
        ("E-001/E-002 agree", "E-001/E-002 agree"),
    ] {
        let tried = world.tries(learned, "#1", "Is it so?");
        world.closes(tried, "refuted", &[learned]);
        let report = json_of(&world.reports(&holds_the_upload));
        let known = report["goals"][0]["how_we_know"]["experiments"].as_array();
        let last = known.unwrap().last().unwrap();
        assert_eq!(last["learned"], told);
    }
}

fn usage_line(goal: &str) -> Option<&str> {
    let mut lines = goal.lines().filter(|line| line.contains("Tokens used"));
    let line = lines.next();
    assert_eq!(lines.next(), None, "{goal}");
    line
}

#[test]
fn a_goals_usage_is_the_sum_over_every_attempt_of_its_units_landed_or_handed_back() {
    let world = World::of_two_goals();
    let signed = world.works_on(2, "Sign the archive");
    world.has_a_session(signed, 1, Some([4_000, 50_000, 600]));
    let second = world.is_handed_back_and_tried_again(signed);
    assert_eq!(second, 2);
    world.has_a_session(signed, second, Some([1, 20, 300]));
    world.lands_at(signed, second, 2, 12);

    let report = world.reports(&holds_the_upload);
    assert_eq!(
        report.goals[0].usage,
        Some(Usage {
            sessions: 2,
            usage_unknown: 0,
            input_tokens: Some(4_001),
            cached_input_tokens: Some(50_020),
            output_tokens: Some(900),
        }),
        "Sum every attempt of the goal's units, not only the one that landed"
    );
    let words = report.human();
    let goals = goals_in(&words);
    assert!(goals[0].contains("- Sign the archive (#2): landed"));
    assert_eq!(
        usage_line(goals[0]),
        Some("Tokens used: 4,001 in, 50,020 cached, 900 out (2 of 2 sessions reported)")
    );
    assert_eq!(usage_line(goals[1]), None, "It had no session: {words}");
    let shown = json_of(&report);
    assert_eq!(
        shown["goals"][0]["usage"],
        json!({
            "sessions": 2,
            "usage_unknown": 0,
            "input_tokens": 4_001,
            "cached_input_tokens": 50_020,
            "output_tokens": 900
        })
    );
    assert_eq!(shown["goals"][1]["usage"], Value::Null);
}

#[test]
fn a_corrected_goal_ends_with_its_tokens_and_a_seen_one_keeps_to_one_line_with_them_in_json() {
    let world = World::of_two_goals();
    let announced = world.works_on(4, "Announce it");
    world.has_a_session(announced, 1, Some([1, 20, 300]));
    let tidied = world.works_on(9, "Tidy up");
    world.has_a_session(tidied, 1, Some([2, 30, 400]));
    world.is_seen(1);
    world.is_corrected(9, "Dust is not the point", None);

    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let ending = "
What landed since
Nothing has landed since

Tokens used: 2 in, 30 cached, 400 out (1 of 1 session reported)

== Goals you have seen ==
- Release on Fridays (#1): 0 landed, 0 of them active";
    assert!(the_goals_of(&words).ends_with(ending), "{words}");
    let shown = json_of(&report);
    let input = [0, 1].map(|goal| shown["goals"][goal]["usage"]["input_tokens"].clone());
    assert_eq!(input, [json!(2), json!(1)]);
}

#[test]
fn a_session_without_usage_is_counted_as_not_reported_and_never_as_zero_tokens() {
    let world = World::of_two_goals();
    let signed = world.works_on(2, "Sign the archive");
    let uploaded = world.works_on(3, "Upload the archive");
    world.has_a_session(signed, 1, Some([1, 20, 300]));
    world.has_a_session(signed, 1, None);
    world.has_a_session(uploaded, 1, Some([2, 30, 400]));
    let tidied = world.works_on(9, "Tidy up");
    world.has_a_session(tidied, 1, None);

    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let goals = goals_in(&words);
    assert_eq!(
        usage_line(goals[0]),
        Some(
            "Tokens used: at least 3 in, at least 50 cached, at least 700 out (2 of 3 sessions reported)"
        )
    );
    assert_eq!(
        usage_line(goals[1]),
        Some("Tokens used: unknown (0 of 1 session reported)")
    );
    let shown = json_of(&report);
    assert_eq!(shown["goals"][0]["usage"]["usage_unknown"], json!(1));
    assert_eq!(
        shown["goals"][1]["usage"],
        json!({
            "sessions": 1,
            "usage_unknown": 1,
            "input_tokens": null,
            "cached_input_tokens": null,
            "output_tokens": null
        })
    );
}

#[test]
fn a_filed_units_sessions_count_once_for_the_goal_of_its_own_issue_or_else_its_filers() {
    let world = World::of_two_goals();
    let parent = world.works_on(4, "Announce it");
    let drafted = world.works_on(51, "Draft the text");
    let tidied = world.works_on(9, "Tidy up");
    let stray = world.works_on(50, "Stray");
    world.files(parent, drafted);
    world.has_a_session(parent, 1, Some([1, 1, 1]));
    world.has_a_session(drafted, 1, Some([10, 10, 10]));
    world.has_a_session(tidied, 1, Some([100, 100, 100]));
    world.has_a_session(stray, 1, Some([1_000, 1_000, 1_000]));
    let input = |world: &World| {
        let report = world.reports(&holds_the_upload);
        [0, 1].map(|goal| report.goals[goal].usage.unwrap().input_tokens.unwrap())
    };
    assert_eq!(input(&world), [11, 100]);

    let world = World::of_two_goals();
    let parent = world.works_on(4, "Announce it");
    let tidied = world.works_on(9, "Tidy up");
    world.files(parent, tidied);
    world.has_a_session(parent, 1, Some([1, 1, 1]));
    world.has_a_session(tidied, 1, Some([100, 100, 100]));
    assert_eq!(input(&world), [1, 100]);
}

#[test]
fn usage_that_cannot_be_read_is_uncertain_and_the_rest_of_the_report_stands() {
    let world = World::of_two_goals();
    let signed = world.works_on(2, "Sign the archive");
    world.has_a_session(signed, 1, Some([1, 20, 300]));
    std::fs::remove_file(world.state_dir().join("log.db")).unwrap();
    let report = world.reports(&holds_the_upload);
    let words = report.human();
    let goals = goals_in(&words);
    let unread =
        "- Release on Fridays (#1): cannot tell what its sessions used. cannot read the log";
    assert!(parts_of(goals[0])[3].contains(unread), "{words}");
    let state_dir = world.dir.path().to_str().unwrap();
    assert!(!words.contains(state_dir), "{words}");
    assert!(!json_of(&report).to_string().contains(state_dir));
    assert_eq!(usage_line(goals[0]), None);
    assert_eq!(report.goals[0].usage, None);
    assert!(!goals[1].contains("sessions used"), "{words}");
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
fn a_correction_after_the_cursor_shows_its_goal_and_the_groups_keep_their_order() {
    let world = World::of_two_goals();
    let seen_before = world.works_on(4, "Announce it");
    world.is_seen(1);
    let cursor = world.cursor();
    world.is_corrected(9, "Dust is not the point", None);
    let corrected = world.since(cursor);
    assert_eq!(shown(&corrected), ["Tidy up (#9)"]);
    assert_eq!(unchanged(&corrected), 1);
    let words = corrected.human();
    assert!(
        words.contains("\nWhat was misunderstood\nDust is not the point\n"),
        "{words}"
    );
    assert_eq!(shown(&world.since(corrected.cursor)).len(), 0);

    world.sticks(seen_before, "it failed");
    let both = world.since(cursor);
    assert_eq!(shown(&both), ["Tidy up (#9)", "Release on Fridays (#1)"]);

    world.is_seen(9);
    assert_eq!(shown(&world.since(cursor)), ["Release on Fridays (#1)"]);
}

#[test]
fn tokens_used_after_the_cursor_show_no_goal_until_its_unit_moves_and_then_all_are_summed() {
    let world = World::of_two_goals();
    let announced = world.works_on(4, "Announce it");
    world.has_a_session(announced, 1, Some([1, 20, 300]));
    let cursor = world.cursor();
    world.has_a_session(announced, 1, Some([2, 30, 400]));
    let used = world.since(cursor);
    assert_eq!((shown(&used).len(), unchanged(&used)), (0, 2));

    world.sticks(announced, "it failed");
    let moved = world.since(cursor);
    assert_eq!(shown(&moved), ["Release on Fridays (#1)"]);
    let words = moved.human();
    assert_eq!(
        usage_line(goals_in(&words)[0]),
        Some("Tokens used: 3 in, 50 cached, 700 out (2 of 2 sessions reported)")
    );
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
    let refused = world.read(&holds_the_upload, Some(cursor)).unwrap_err();
    assert!(refused.to_string().contains("goals refresh"), "{refused}");
}

#[test]
fn an_experiment_closed_after_the_cursor_shows_its_goal_and_the_others_stay_out() {
    let world = World::of_two_goals();
    let checklist = world.tries("Checklist", "#1", "Does it help?");
    let broom = world.tries("Broom", "#9", "Does it sweep?");
    let stray = world.tries("Stray", "#77", "Whose is it?");
    let quiet = world.tries("Quiet stray", "#77", "Is it still?");
    for experiment in [checklist, broom, stray, quiet] {
        world.was_written(experiment, later(-60));
    }
    let cursor = world.cursor();
    let before = world.since(cursor);
    assert_eq!((shown(&before).len(), unchanged(&before)), (0, 2));
    assert!(!before.human().contains("(E-"), "{}", before.human());

    world.closes(checklist, "refuted", &["It slowed us"]);
    world.was_written(checklist, later(60));
    let refuted = world.since(cursor);
    assert_eq!(shown(&refuted), ["Release on Fridays (#1)"]);
    assert_eq!(unchanged(&refuted), 1);
    let words = refuted.human();
    let result = "- Checklist (E-001): experiment refuted. It slowed us";
    assert!(parts_of(goals_in(&words)[0])[2].contains(result), "{words}");
    assert!(!words.contains(OF_NO_GOAL), "{words}");

    world.was_written(stray, later(60));
    let words = world.since(cursor).human();
    let group = format!("{OF_NO_GOAL}\n- Stray (E-003): experiment open. Whose is it?");
    assert_eq!(goals_in(&words)[1].trim(), group);
}

#[test]
fn a_goal_not_shown_in_full_still_tells_its_experiments() {
    let world = World::of_two_goals();
    let checklist = world.tries("Checklist", "#1", "Does it help?");
    world.tries("Two readers", "#1", "Do two find more?");
    let broom = world.tries("Broom", "#9", "Does it sweep?");
    world.tries("Mop", "#9", "Does it dry?");
    for nth in 1..=4 {
        world.was_written(format!("E-00{nth}").parse().unwrap(), later(-60));
    }
    world.is_seen(1);
    world.is_corrected(9, "Dust is not the point", None);
    let cursor = world.cursor();

    world.closes(checklist, "refuted", &["It slowed us"]);
    world.was_written(checklist, later(60));
    world.closes(broom, "refuted", &["It raised dust"]);
    world.was_written(broom, later(60));
    let words = world.since(cursor).human();
    let of_the_seen = "
== Goals you have seen ==
- Release on Fridays (#1): 0 landed, 0 of them active; experiment refuted: Checklist (E-001); experiment open: Two readers (E-002)
";
    assert!(words.contains(of_the_seen), "{words}");
    let of_the_corrected = "
Its experiments
- Broom (E-003): experiment refuted. It raised dust
- Mop (E-004): experiment open. Does it dry?
";
    assert!(words.contains(of_the_corrected), "{words}");

    std::fs::write(world.experiments().path(checklist), "id = ").unwrap();
    let words = world.since(cursor).human();
    for told in [
        "- Release on Fridays (#1): 0 landed, 0 of them active; cannot tell which experiments it has",
        "\nIts experiments\n- Tidy up (#9): cannot tell which experiments it has. experiments/E-001.toml is not",
    ] {
        assert!(words.contains(told), "{told}: {words}");
    }
}

#[test]
fn no_goal_counts_as_unchanged_while_the_experiments_cannot_be_read() {
    let world = World::of_two_goals();
    let torn = world.tries("Checklist", "#1", "Does it help?");
    world.was_written(torn, later(-60));
    let cursor = world.cursor();
    assert_eq!(unchanged(&world.since(cursor)), 2);
    std::fs::write(world.experiments().path(torn), "id = ").unwrap();
    let report = world.since(cursor);
    assert_eq!((shown(&report).len(), unchanged(&report)), (2, 0));
}
