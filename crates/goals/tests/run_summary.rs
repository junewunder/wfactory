#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use experiments::{New, Records};
use goals::{
    Fact, Landed, Listed, Listing, Parent, Places, RUN_SUMMARIES_DIR, RunSummary, Sources,
    last_run_summary, run_summary, summarize_run,
};
use store::Store;
use tracker::{
    ADD_UNIT_STEP, AskedBy, NewQuestion, Outside, PULL_REQUEST_LANDED_STEP, RunId, Runs, Up,
};
use wf::{Holds, SignedDuration, Timestamp, Tracker, UnitId, Value, issue_key, json};

const REPO: &str = "o/r";
const NOTHING_WAITS: &str = "Nothing needs the operator: no question is open and no unit is stuck";

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

fn url(number: u64) -> String {
    format!("https://github.test/{REPO}/issues/{number}")
}

fn issue(number: u64, title: &str, parent: Option<(u64, &str)>) -> Listed {
    Listed {
        number,
        url: url(number),
        state: String::from("open"),
        title: Some(title.to_owned()),
        reason: None,
        parent: parent.map(|(number, title)| Parent {
            number,
            url: url(number),
            title: Some(title.to_owned()),
        }),
        created_at: Some(at(0)),
        closed_at: None,
    }
}

fn listing() -> Listing {
    let friday = Some((1, "Release on Fridays"));
    Listing {
        read_at: at(0),
        repo: String::from(REPO),
        limit: 100,
        issues: vec![
            issue(1, "Release on Fridays", None),
            issue(2, "Sign the archive", friday),
            issue(3, "Upload the archive", friday),
            issue(4, "Announce it", friday),
            issue(9, "Tidy up", None),
        ],
    }
}

fn on_main(commit: &str) -> Fact<Landed, String> {
    Fact::Known(Landed {
        commit: commit.to_owned(),
        branch: String::from("origin/main"),
    })
}

fn holds_the_upload(commit: &str) -> Holds {
    match commit {
        "landed-3" => Holds::Held,
        _ => Holds::NotHeld,
    }
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn state_dir(&self) -> &Path {
        self.dir.path()
    }

    fn store(&self) -> Store {
        Store::open(&self.state_dir().join("state.db"), uuid::Uuid::nil()).unwrap()
    }

    fn opens_a_run(&self, second: i64) -> RunId {
        let up = Up {
            lanes: Some(1),
            ..Up::default()
        };
        let opened = Runs::new(&mut self.store()).up(&up, at(second)).unwrap();
        assert!(opened.new);
        opened.run.id
    }

    fn closes_the_run(&self, second: i64) {
        let mut store = self.store();
        let mut runs = Runs::new(&mut store);
        let open = runs.open_run().unwrap().unwrap();
        assert!(runs.close(&open, || at(second)).unwrap());
    }

    fn works_on(&self, key: &str, title: &str, second: i64) -> UnitId {
        let candidate = Outside::new(key, title, "issue");
        Tracker::new(&mut self.store())
            .claim_outside(
                "lane",
                SignedDuration::from_hours(1),
                at(second),
                &[candidate],
            )
            .unwrap()
            .unwrap()
            .unit
            .id
    }

    fn works_on_issue(&self, number: u64, second: i64) -> UnitId {
        self.works_on(&issue_key(REPO, number), "Work", second)
    }

    fn records(&self, unit: UnitId, kind: &str, input: &Value, result: &Value) {
        let store = self.store();
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 1, ?2, ?3, 0)",
            rusqlite::params![unit.0, kind, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?2, ended_at = 0 WHERE unit = ?1",
            rusqlite::params![unit.0, result.to_string()],
        )
        .unwrap();
    }

    fn lands(&self, unit: UnitId, commit: &str, second: i64) {
        self.records(
            unit,
            PULL_REQUEST_LANDED_STEP,
            &json!({"commit": commit}),
            &json!(commit),
        );
        Tracker::new(&mut self.store())
            .finish(unit, 1, "it landed", at(second))
            .unwrap();
    }

    fn lands_issue(&self, number: u64, second: i64) {
        let unit = self.works_on_issue(number, second);
        self.lands(unit, &format!("landed-{number}"), second);
    }

    fn sticks(&self, unit: UnitId, why: &str) {
        Tracker::new(&mut self.store())
            .escalate(unit, 1, why, at(150))
            .unwrap();
    }

    fn asks(&self, unit: UnitId, title: &str) {
        let question = NewQuestion {
            title,
            asked_by: Some(AskedBy { unit, attempt: 1 }),
            ..NewQuestion::default()
        };
        Tracker::new(&mut self.store())
            .add_question(&question, at(150))
            .unwrap();
    }

    fn sums_up_with(
        &self,
        listing: Result<Listing, String>,
        landed: &dyn Fn(&str) -> Fact<Landed, String>,
        active: &dyn Fn(&str) -> Holds,
    ) -> RunSummary {
        let sources = Sources {
            demonstrated: &|_| Fact::None,
            landed,
            active,
        };
        let places = Places::of(self.state_dir(), None).unwrap();
        summarize_run(
            self.state_dir(),
            "factory",
            &places,
            listing,
            &sources,
            &Records::of_checkout(self.dir.path()).all().unwrap(),
            at(200),
        )
        .unwrap()
    }

    fn sums_up(&self) -> RunSummary {
        self.sums_up_with(Ok(listing()), &on_main, &holds_the_upload)
    }
}

fn landed_words(words: &str) -> &str {
    let from = words.find("anded during the run").unwrap();
    let to = words.find("\n\nUnits still queued").unwrap();
    &words[from..to]
}

#[test]
fn the_summary_names_what_landed_during_the_run_under_its_goal_and_nothing_that_landed_before() {
    let world = World::new();
    world.lands_issue(9, 50);
    world.opens_a_run(100);
    world.lands_issue(2, 120);
    world.lands_issue(3, 130);
    let summary = world.sums_up();
    let words = summary.human();
    assert_eq!(
        landed_words(&words),
        "anded during the run: 2\n\nRelease on Fridays (#1)\n- Sign the archive (#2): landed, the run did not have it\n- Upload the archive (#3): active, the run had it"
    );
    assert!(!words.contains("Tidy up"), "{words}");
    let shown = serde_json::to_value(&summary).unwrap();
    assert_eq!(
        shown["landed"],
        json!([{
            "goal": {"title": "Release on Fridays", "id": "#1"},
            "issues": [
                {"title": "Sign the archive", "id": "#2", "state": "landed", "cannot_tell": null, "commit": "landed-2", "landed_at": at(120)},
                {"title": "Upload the archive", "id": "#3", "state": "active", "cannot_tell": null, "commit": "landed-3", "landed_at": at(130)}
            ]
        }])
    );
}

#[test]
fn a_stuck_unit_has_its_reason_and_an_open_question_its_title_and_the_rest_is_counted() {
    let world = World::new();
    world.opens_a_run(100);
    let stuck = world.works_on_issue(2, 110);
    world.asks(stuck, "Which key?");
    world.sticks(stuck, "the key is gone");
    let waiting = world.works_on_issue(3, 110);
    Tracker::new(&mut world.store())
        .suspend(waiting, 1, "for a while", at(120))
        .unwrap();
    for title in ["Sweep", "Dust"] {
        Tracker::new(&mut world.store())
            .add(title, "", "chore", at(120))
            .unwrap();
    }
    let summary = world.sums_up();
    let words = summary.human();
    for said in [
        String::from("Needs the operator: 1 open question and 1 stuck unit"),
        String::from("- Which key? (q:1)\n  Goal: Release on Fridays (#1)"),
        format!("- Work (unit {stuck}): stuck. the key is gone\n"),
        String::from("Nothing landed during the run"),
        String::from("Units still queued: 2, still waiting: 1"),
    ] {
        assert!(words.contains(&said), "{said:?}: {words}");
    }
    assert!(!words.contains(NOTHING_WAITS), "{words}");
}

#[test]
fn an_experiment_a_stuck_unit_cites_is_named_in_the_summary() {
    let world = World::new();
    let new = New {
        name: String::from("Checklist"),
        question: String::from("Does it help?"),
        goal: "#1".parse().unwrap(),
        parent: None,
        targets: None,
    };
    let tried = Records::of_checkout(world.dir.path()).create(&new).unwrap();
    world.opens_a_run(100);
    let stuck = world.works_on_issue(2, 110);
    world.sticks(stuck, &format!("{} has no result", tried.id()));
    let words = world.sums_up().human();
    assert!(
        words.contains("stuck. Checklist (E-001) has no result\n"),
        "{words}"
    );
}

#[test]
fn with_no_question_open_and_no_unit_stuck_nothing_waits_on_the_owner() {
    let world = World::new();
    world.opens_a_run(100);
    world.lands_issue(2, 120);
    let words = world.sums_up().human();
    assert!(words.contains(NOTHING_WAITS), "{words}");
}

#[test]
fn a_landed_unit_that_is_no_issues_own_is_under_the_goal_it_was_filed_for_or_under_none() {
    let world = World::new();
    world.opens_a_run(100);
    let parent = world.works_on_issue(4, 110);
    let child = world.works_on("draft", "Draft the text", 110);
    let stray = world.works_on("stray", "Stray", 110);
    world.records(
        parent,
        ADD_UNIT_STEP,
        &json!({"key": "draft", "title": "Draft the text"}),
        &json!({"unit": child, "filed": true}),
    );
    world.lands(child, "landed-draft", 120);
    world.lands(stray, "landed-stray", 130);
    let words = world.sums_up().human();
    assert_eq!(
        landed_words(&words),
        format!(
            "anded during the run: 2\n\nRelease on Fridays (#1)\n- Draft the text (unit {child}): landed, the run did not have it\n\nFor no goal in the issue list\n- Stray (unit {stray}): landed, the run did not have it"
        )
    );
}

#[test]
fn what_cannot_be_told_about_a_landing_stands_with_its_reason() {
    let world = World::new();
    world.opens_a_run(100);
    world.lands_issue(2, 120);
    let no_copy = |_: &str| Holds::CannotTell {
        why: String::from("the copy is gone"),
    };
    let unfetched = |_: &str| Fact::Unknown {
        why: String::from("run git fetch"),
    };
    let line = |landed: &dyn Fn(&str) -> Fact<Landed, String>, active: &dyn Fn(&str) -> Holds| {
        let summary = world.sums_up_with(Ok(listing()), landed, active);
        let state = serde_json::to_value(&summary).unwrap()["landed"][0]["issues"][0]["state"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(state, "unknown");
        summary.human()
    };
    let words = line(&on_main, &no_copy);
    let said =
        "- Sign the archive (#2): landed, cannot tell whether the run had it: the copy is gone";
    assert!(words.contains(said), "{words}");
    let words = line(&unfetched, &holds_the_upload);
    let said = "- Sign the archive (#2): landed, cannot tell whether it is on the default branch: run git fetch";
    assert!(words.contains(said), "{words}");
}

#[test]
fn no_path_of_the_machine_and_no_second_line_reaches_the_summary_or_its_file() {
    let world = World::new();
    world.opens_a_run(100);
    let stuck = world.works_on("stuck", "Read /home/ada/title", 110);
    world.asks(stuck, "Keep /home/ada/question?");
    world.sticks(stuck, "cannot read /home/ada/reason\nsaid the session");
    let landed = world.works_on("a", "Sign the archive", 110);
    world.lands(landed, "landed-2", 120);
    let no_copy = |_: &str| Holds::CannotTell {
        why: String::from("/home/ada/copy is gone"),
    };
    let broken = Err(String::from("cannot parse /home/ada/goals.json"));
    let summary = world.sums_up_with(broken, &on_main, &no_copy);
    summary.keep(world.state_dir()).unwrap();
    world.closes_the_run(200);
    let file = world
        .state_dir()
        .join(RUN_SUMMARIES_DIR)
        .join(format!("{}.json", summary.run));
    let read = last_run_summary(world.state_dir()).unwrap().unwrap();
    assert_eq!(read, summary);
    for shown in [read.human(), std::fs::read_to_string(file).unwrap()] {
        assert!(!shown.contains("/home/ada"), "{shown}");
        assert!(!shown.contains("said the session"), "{shown}");
        for said in ["Read", "Keep", "cannot read", "cannot parse", "had it:"] {
            let said = format!("{said} [path outside the checkout]");
            assert!(shown.contains(&said), "{said:?}: {shown}");
        }
    }
}

#[test]
fn without_an_issue_list_the_summary_still_names_what_landed_and_says_why_it_has_no_goals() {
    let world = World::new();
    world.opens_a_run(100);
    let unit = world.works_on("a", "Sign the archive", 110);
    world.lands(unit, "landed-2", 120);
    let never = Err(String::from("the issue list was never read"));
    let words = world
        .sums_up_with(never, &on_main, &holds_the_upload)
        .human();
    assert_eq!(
        landed_words(&words),
        format!(
            "anded during the run: 1\nNot grouped by goal: the issue list was never read\n\n- Sign the archive (unit {unit}): landed, the run did not have it"
        )
    );
}

#[test]
fn the_last_ended_run_is_the_latest_an_earlier_one_is_found_by_its_id_and_an_open_one_has_none() {
    let world = World::new();
    assert_eq!(last_run_summary(world.state_dir()).unwrap(), None);
    let first = world.opens_a_run(100);
    world.lands_issue(2, 120);
    let of_the_first = world.sums_up();
    of_the_first.keep(world.state_dir()).unwrap();
    assert_eq!(last_run_summary(world.state_dir()).unwrap(), None);
    let open = run_summary(world.state_dir(), first).unwrap_err();
    assert!(open.to_string().contains("still open"), "{open}");
    world.closes_the_run(200);

    let second = world.opens_a_run(300);
    world.lands_issue(3, 320);
    assert_eq!(
        last_run_summary(world.state_dir()).unwrap().as_ref(),
        Some(&of_the_first)
    );
    let of_the_second = world.sums_up();
    of_the_second.keep(world.state_dir()).unwrap();
    world.closes_the_run(400);
    let last = last_run_summary(world.state_dir()).unwrap().unwrap();
    assert_eq!((last.run, &last), (second, &of_the_second));
    assert!(!last.human().contains("Sign the archive"), "{last:?}");
    assert_eq!(run_summary(world.state_dir(), first).unwrap(), of_the_first);
    assert!(run_summary(world.state_dir(), RunId(99)).is_err());

    let kept = world.state_dir().join(RUN_SUMMARIES_DIR);
    std::fs::remove_file(kept.join(format!("{second}.json"))).unwrap();
    let missing = last_run_summary(world.state_dir()).unwrap_err().to_string();
    assert!(
        missing.contains(&format!("run {second} ended without a summary")),
        "{missing}"
    );
}
