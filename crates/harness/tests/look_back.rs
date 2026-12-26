#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use support::{answers, git, logged, succeeds, wfactory};
use wf::{Value, json};

const OLD: &str = "made-up-old";
const NEW: &str = "made-up-new";
const FRICTION: &str = "just check";
const OTHER: &str = "git status";
const MINUTE: i64 = 60_000;

struct Fixture {
    dir: tempfile::TempDir,
    log: Connection,
    journal: Connection,
    sessions: i64,
}

fn friction_name() -> String {
    let hash = format!("{:x}", Sha256::digest(FRICTION));
    format!("command:{}", &hash[..8])
}

impl Fixture {
    fn with_an_adoption_after_an_experiment_on(friction: &str) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let adoptions = dir.path().join("experiments/adoptions");
        std::fs::create_dir(&state).unwrap();
        std::fs::create_dir_all(&adoptions).unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(
            dir.path().join("experiments/E-001.toml"),
            format!(
                "id = \"E-001\"\nname = \"made-up job\"\nstatus = \"closed\"\ngoal = \"#12\"\n\
                 question = \"Does it help?\"\nfriction = \"{friction}\"\noutcome = \"supported\"\n\
                 learned = [\"it did\"]\nuncertain = \"nothing\"\nnext = \"nothing\"\n"
            ),
        )
        .unwrap();
        std::fs::write(
            adoptions.join("A-001.toml"),
            format!(
                "id = \"A-001\"\ntitle = \"Made-up job\"\nreplaces = \"nothing\"\n\
                 evidence = [\"E-001\"]\nreopen_when = \"never\"\n\
                 [[scope]]\npath = \"experiments\"\n\
                 [default_arm]\nfingerprint_before = \"{OLD}\"\nfingerprint_after = \"{NEW}\"\n"
            ),
        )
        .unwrap();
        let log = wf::log_path(&state);
        drop(logdb::open(&log, "fixture".into(), |error| panic!("{error}")).unwrap());
        let database = state.join(wf::DATABASE_FILE);
        drop(store::Store::open(&database, uuid::Uuid::from_u128(1)).unwrap());
        let journal = Connection::open(database).unwrap();
        journal.pragma_update(None, "foreign_keys", false).unwrap();
        Fixture {
            log: Connection::open(log).unwrap(),
            journal,
            sessions: 0,
            dir,
        }
    }

    fn event(&self, name: &str, at: i64, fields: &Value) {
        self.log
            .execute(
                "INSERT INTO event (at, level, target, name, invocation, fields) VALUES (?1, 'INFO', 'fixture', ?2, 'fixture', ?3)",
                params![at * 1000, name, fields.to_string()],
            )
            .unwrap();
    }

    fn given(&self, unit: i64, at: i64, fingerprint: &str) {
        let fields = json!({ "unit": unit, "attempt": 1, "fingerprint": fingerprint });
        self.event("arm.given", at, &fields);
    }

    fn starts(&mut self, fingerprint: &str) -> i64 {
        self.sessions += 1;
        let (unit, at) = (self.sessions, self.sessions * MINUTE);
        self.given(unit, at, fingerprint);
        self.journal
            .execute(
                "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at) VALUES (?1, ?1, 1, 1, 'session', '{}', ?2)",
                params![unit, at],
            )
            .unwrap();
        unit
    }

    fn ends(&self, unit: i64, commands: &[&str]) {
        let (at, job) = (unit * MINUTE + 1000, 1000 + unit);
        self.event(
            "session.ended",
            at,
            &json!({
                "unit": unit, "attempt": 1, "job": job, "effect": unit, "workspace": "/w",
                "tool_calls": commands.len(),
            }),
        );
        for (n, command) in commands.iter().enumerate() {
            self.event(
                "session.tool",
                at,
                &json!({
                    "unit": unit, "attempt": 1, "job": job, "n": n, "tool": "Bash",
                    "input": command,
                }),
            );
        }
        self.journal
            .execute(
                "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
                params![json!({ "job": job }).to_string(), at, unit],
            )
            .unwrap();
    }

    fn ran(&mut self, fingerprint: &str, sessions: usize, command: &str) {
        for _ in 0..sessions {
            let unit = self.starts(fingerprint);
            self.ends(unit, &[command]);
        }
    }

    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut command = wfactory(self.dir.path());
        command
            .args(args)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"));
        command
    }

    fn looks_back(&self) {
        succeeds(self.command(&["schedule", "run", "look-back-at-adoptions"]));
    }

    fn answer(&self) -> Value {
        let listed = answers(self.command(&["experiment", "adoptions", "--json"]));
        let looks = listed[0]["look_backs"].as_array().unwrap();
        assert_eq!(looks.len(), 1, "{listed}");
        looks[0].clone()
    }

    fn says(&self) -> String {
        let said = succeeds(self.command(&["experiment", "adoptions"])).stdout;
        String::from_utf8(said).unwrap()
    }

    fn recorded(&self) -> Vec<Value> {
        logged(&self.dir.path().join("state"), "adoption.looked_back")
    }
}

#[test]
fn the_twentieth_session_after_gives_a_comparison_that_is_recorded_once() {
    let mut fixture = Fixture::with_an_adoption_after_an_experiment_on(&friction_name());
    fixture.ran(OLD, 15, FRICTION);
    fixture.ran(OLD, 10, OTHER);
    fixture.ran("made-up-trial", 30, FRICTION);
    fixture.ran(NEW, 4, FRICTION);
    fixture.ran(NEW, 15, OTHER);
    fixture.looks_back();
    let answer = fixture.answer();
    assert_eq!(answer["answer"], "too_few_sessions", "{answer}");
    assert_eq!(answer["after"]["judged"], 19);
    assert!(fixture.recorded().is_empty());
    assert!(
        fixture.says().contains(
            "too few sessions: 25 judged of 25 started before and 19 judged of 19 started after"
        ),
        "{}",
        fixture.says()
    );

    fixture.ran(NEW, 1, FRICTION);
    fixture.looks_back();
    let compared = fixture.answer();
    assert_eq!(compared["answer"], "compared", "{compared}");
    assert_eq!(
        compared["before"],
        json!({ "started": 25, "judged": 25, "matching": 15, "rate": 0.6 })
    );
    assert_eq!(
        compared["after"],
        json!({ "started": 20, "judged": 20, "matching": 5, "rate": 0.25 })
    );
    assert!(compared["recorded_at"].is_string(), "{compared}");
    let said = fixture.says();
    for part in [
        "before 15 of 25 judged sessions had it (60%, 25 started)",
        "after 5 of 20 judged sessions had it (25%, 20 started); still there, but clearly rarer: 60% of judged sessions before, 25% after (chance of so few after if nothing had changed: ",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }

    fixture.ran(NEW, 10, FRICTION);
    fixture.looks_back();
    assert_eq!(fixture.answer(), compared, "the first comparison stands");
    let recorded = fixture.recorded();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0]["adoption"], "A-001");
    assert_eq!(recorded[0]["matching_after"], 5);
}

#[test]
fn a_merged_adoption_is_not_active_until_a_session_starts_under_its_later_fingerprint() {
    let mut fixture = Fixture::with_an_adoption_after_an_experiment_on(&friction_name());
    fixture.ran(OLD, 45, FRICTION);
    fixture.given(45, 45 * MINUTE + 1, NEW);
    fixture.looks_back();
    let not_yet = json!({ "friction": friction_name(), "answer": "not_active_yet" });
    assert_eq!(
        fixture.answer(),
        not_yet,
        "a restart that logs the arm again after a session started gives that session nothing new"
    );
    assert!(fixture.says().contains("not active yet"));
    assert!(fixture.recorded().is_empty());

    fixture.ran(NEW, 20, OTHER);
    fixture.looks_back();
    let compared = fixture.answer();
    assert_eq!(compared["answer"], "compared", "{compared}");
    assert_eq!(compared["change"]["verdict"], "gone");
    assert_eq!(compared["before"]["matching"], 45);
    assert_eq!(compared["after"]["matching"], 0);
}

#[test]
fn a_rare_friction_not_seen_after_an_adoption_is_not_called_gone() {
    let mut fixture = Fixture::with_an_adoption_after_an_experiment_on(&friction_name());
    fixture.ran(OLD, 2, FRICTION);
    fixture.ran(OLD, 38, OTHER);
    fixture.ran(NEW, 20, OTHER);
    fixture.looks_back();
    let change = &fixture.answer()["change"];
    assert_eq!(change["verdict"], "not_seen_since_but_could_be_chance");
    assert_eq!(change["clean_sessions_still_needed"], 118);
    let said = fixture.says();
    assert!(
        said.contains("could be chance: 118 more clean sessions would settle it"),
        "{said}"
    );
}

#[test]
fn a_session_counts_under_the_effort_it_started_at_and_under_none_while_it_waits_to_start() {
    let mut fixture = Fixture::with_an_adoption_after_an_experiment_on(&friction_name());
    fixture.ran(OLD, 1, FRICTION);
    let mut started = |effort_set: Option<&str>| {
        let unit = fixture.starts(OLD);
        fixture
            .log
            .execute(
                "UPDATE event SET fields = json_set(fields, '$.fingerprints_by_effort', ?1) WHERE name = 'arm.given' AND at = ?2",
                params![json!({ "low": NEW }).to_string(), unit * MINUTE * 1000],
            )
            .unwrap();
        if let Some(effort_set) = effort_set {
            let selected = json!({ "effect": unit, "effort_set": effort_set });
            fixture.event("worker.selected", unit * MINUTE, &selected);
        }
        unit
    };
    let at_low = started(Some("low"));
    started(None);
    fixture.ends(at_low, &[FRICTION]);
    fixture.looks_back();
    let answer = fixture.answer();
    assert_eq!(answer["before"]["started"], 1, "{answer}");
    assert_eq!(answer["after"]["started"], 1, "{answer}");
    assert_eq!(answer["after"]["matching"], 1, "{answer}");
}

#[test]
fn a_session_that_cannot_show_the_friction_is_started_and_not_judged() {
    let mut fixture = Fixture::with_an_adoption_after_an_experiment_on(&friction_name());
    fixture.ran(OLD, 20, FRICTION);
    fixture.ran(NEW, 19, OTHER);
    let made_no_call = fixture.starts(NEW);
    fixture.ends(made_no_call, &[]);
    fixture.ran(NEW, 1, &"x".repeat(lane::BASH_COMMAND_CHARS));
    fixture.starts(NEW);
    fixture.looks_back();
    let answer = fixture.answer();
    assert_eq!(answer["answer"], "too_few_sessions", "{answer}");
    assert_eq!(answer["after"]["started"], 22);
    assert_eq!(answer["after"]["judged"], 19);
}

#[test]
fn a_friction_no_detector_names_is_said_to_be_unmeasurable_and_fails_no_run() {
    let mut fixture = Fixture::with_an_adoption_after_an_experiment_on("made-up trouble");
    fixture.ran(NEW, 1, OTHER);
    fixture.looks_back();
    assert_eq!(fixture.answer()["answer"], "no_such_friction");
    assert!(fixture.says().contains("cannot be measured"));
}
