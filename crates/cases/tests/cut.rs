#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use cases::{
    ASSIGNMENT_DIR, CASES_DIR, Cut, CutCase, REPO_DIR, Split, Use, assigned_split, cut, materialize,
};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use store::Store;
use tracker::{Claim, HandOff, LanderTakes, NewUnit, PULL_REQUEST_LANDED_STEP, Tracker, UnitId};

const ID: &str = "greet-the-world";
const KEY: &str = "github:o/r#7";
const SIBLING: &str = "github:o/r#8";
const PARENT: &str = "github:o/r#3";
const TITLE: &str = "Greet \"the\" world";
const UNIT_TITLE: &str = "The title the unit was added with";

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit(dir: &Path, greeting: &str) -> String {
    std::fs::write(dir.join("greeting.txt"), greeting).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", greeting]);
    git(dir, &["rev-parse", "HEAD"])
}

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn issue(parent: Option<u64>) -> Value {
    json!({
        "title": TITLE,
        "parent": parent.map(|number| json!({
            "id": "parent",
            "number": number,
            "state": "OPEN",
            "title": "Greet everyone",
            "url": format!("https://github.test/o/r/issues/{number}"),
        })),
    })
}

fn asks(unit: &'static str, id: &'static str) -> Cut<'static> {
    Cut {
        unit,
        id,
        attempt: 1,
        base: None,
        goal: None,
        split: None,
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    state_dir: PathBuf,
    base: String,
    candidate: String,
    merged: String,
}

impl Fixture {
    fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("factory");
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&state_dir).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join(".git/info/exclude"), "cases/\n").unwrap();
        let base = commit(&root, "hello");
        git(&root, &["checkout", "-q", "-b", "work"]);
        let candidate = commit(&root, "hello, world");
        git(&root, &["checkout", "-q", "main"]);
        git(&root, &["merge", "-q", "--squash", "work"]);
        git(&root, &["commit", "-q", "-m", "Greet the world (#9)"]);
        let merged = git(&root, &["rev-parse", "HEAD"]);
        assert_ne!(merged, candidate);
        Fixture {
            _dir: dir,
            root,
            state_dir,
            base,
            candidate,
            merged,
        }
    }

    fn store(&self) -> Store {
        Store::open(&self.state_dir.join("state.db"), uuid::Uuid::from_u128(1)).unwrap()
    }

    fn claims(&self, key: &str) -> Claim {
        let mut store = self.store();
        let mut tracker = Tracker::new(&mut store);
        let new = NewUnit {
            title: UNIT_TITLE,
            body: "",
            kind: "issue",
            needs: &[],
            starts_from: None,
            payload: None,
            labels: &[],
            priority: Default::default(),
        };
        tracker.ensure(key, &new, now()).unwrap();
        tracker
            .claim("lane", SignedDuration::from_mins(30), now())
            .unwrap()
            .unwrap()
    }

    fn journals(&self, unit: UnitId, attempt: u32, kind: &str, input: &Value, result: &Value) {
        let store = self.store();
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             SELECT ?1, ?2, count(*), ?3, ?4, 0 FROM effect WHERE unit = ?1 AND attempt = ?2",
            rusqlite::params![unit.0, attempt, kind, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = 1 WHERE id = ?2",
            rusqlite::params![result.to_string(), sql.last_insert_rowid()],
        )
        .unwrap();
    }

    fn starts(&self, claim: &Claim, base: &str) {
        self.journals(
            claim.unit.id,
            claim.attempt,
            "workspace",
            &json!({"remote": "origin", "branch": "main"}),
            &json!({"path": "p", "branch": "b", "base": base, "head": base}),
        );
    }

    fn gathers(&self, claim: &Claim, name: &str, content: &str) {
        self.journals(
            claim.unit.id,
            claim.attempt,
            "gather",
            &json!({"name": name}),
            &json!({"gathered": "content", "content": content}),
        );
    }

    fn works(&self, key: &str, issue: &Value) -> Claim {
        let claim = self.claims(key);
        self.starts(&claim, &self.base);
        self.gathers(&claim, "assignment.json", &issue.to_string());
        self.has_a_session(&claim, &json!({"prompt": "Greet the world."}));
        claim
    }

    fn has_a_session(&self, claim: &Claim, input: &Value) {
        self.journals(
            claim.unit.id,
            claim.attempt,
            "session",
            input,
            &json!({"candidate": {"commit": self.candidate}}),
        );
    }

    fn materializes(&self, id: &str) -> BTreeMap<String, String> {
        let made = materialize(&self.root, &self.state_dir, id, Use::Evaluation).unwrap();
        std::fs::read_dir(made.at.join(ASSIGNMENT_DIR))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let content = std::fs::read_to_string(entry.path()).unwrap();
                (entry.file_name().into_string().unwrap(), content)
            })
            .collect()
    }

    fn lands_by_pull_request(&self, claim: &Claim, result: &Value) {
        self.journals(
            claim.unit.id,
            claim.attempt,
            PULL_REQUEST_LANDED_STEP,
            &json!({"number": 9, "commit": self.merged}),
            result,
        );
    }

    fn hands_off(&self, claim: &Claim) {
        let hand_off = HandOff {
            commit: self.candidate.clone(),
            base: self.base.clone(),
            checked: json!({}),
            checks: json!([]),
            scope: None,
        };
        Tracker::new(&mut self.store())
            .hand_off(claim.unit.id, claim.attempt, &hand_off, now())
            .unwrap();
    }

    fn cuts(&self, asked: &Cut<'_>) -> CutCase {
        let journal = std::fs::read(self.state_dir.join("state.db")).unwrap();
        let made = cut(&self.root, &self.state_dir, asked).unwrap();
        assert_eq!(
            std::fs::read(self.state_dir.join("state.db")).unwrap(),
            journal,
            "the journal is only read"
        );
        assert_eq!(made.at, self.file(asked.id));
        made
    }

    fn refused(&self, asked: &Cut<'_>) -> String {
        let before = self.files();
        let error = cut(&self.root, &self.state_dir, asked).unwrap_err();
        assert_eq!(self.files(), before, "a refusal writes nothing");
        format!("{error:#}")
    }

    fn file(&self, id: &str) -> PathBuf {
        self.root.join(CASES_DIR).join(format!("{id}.toml"))
    }

    fn files(&self) -> Vec<(PathBuf, String)> {
        let Ok(entries) = std::fs::read_dir(self.root.join(CASES_DIR)) else {
            return Vec::new();
        };
        let mut files: Vec<_> = entries
            .map(|entry| entry.unwrap().path())
            .map(|path| (path.clone(), std::fs::read_to_string(path).unwrap()))
            .collect();
        files.sort();
        files
    }

    fn manifest(&self, id: &str) -> toml::Table {
        toml::from_str(&std::fs::read_to_string(self.file(id)).unwrap()).unwrap()
    }
}

#[test]
fn a_unit_landed_by_pull_request_is_cut_at_its_merged_commit_and_materializes_unchanged() {
    let fixture = Fixture::new();
    let assignment = issue(Some(3));
    let claim = fixture.works(KEY, &assignment);
    fixture.lands_by_pull_request(
        &claim,
        &json!({"commit": fixture.merged, "files": {"merged_files": "unknown"}}),
    );
    fixture.cuts(&asks(KEY, ID));
    let expected = toml::Table::from_iter([
        (String::from("title"), TITLE.into()),
        (String::from("unit"), KEY.into()),
        (String::from("goal"), PARENT.into()),
        (String::from("attempt"), 1.into()),
        (String::from("base"), fixture.base.as_str().into()),
        (String::from("landed"), fixture.merged.as_str().into()),
        (String::from("split"), assigned_split(PARENT).name().into()),
    ]);
    assert_eq!(fixture.manifest(ID), expected);

    let made = materialize(&fixture.root, &fixture.state_dir, ID, Use::Evaluation).unwrap();
    assert_eq!(made.title, TITLE);
    assert_eq!(
        std::fs::read_to_string(made.at.join(ASSIGNMENT_DIR).join("assignment.json")).unwrap(),
        assignment.to_string()
    );
    assert_eq!(
        git(&made.at.join(REPO_DIR), &["rev-parse", "HEAD"]),
        fixture.base
    );
}

#[test]
fn a_landing_journaled_as_a_bare_commit_is_read_too() {
    let fixture = Fixture::new();
    let claim = fixture.works(KEY, &issue(None));
    fixture.lands_by_pull_request(&claim, &json!(fixture.merged));
    assert_eq!(
        fixture.cuts(&asks(KEY, ID)).landed.as_ref(),
        Some(&fixture.merged)
    );
}

#[test]
fn a_unit_waiting_for_a_lander_has_no_landed_revision_until_the_lander_lands_it() {
    let fixture = Fixture::new();
    let claim = fixture.works(KEY, &issue(None));
    fixture.hands_off(&claim);
    assert_eq!(fixture.cuts(&asks(KEY, "waiting")).landed, None);
    assert!(!fixture.manifest("waiting").contains_key("landed"));
    materialize(
        &fixture.root,
        &fixture.state_dir,
        "waiting",
        Use::Evaluation,
    )
    .unwrap();

    let mut store = fixture.store();
    let mut tracker = Tracker::new(&mut store);
    let taken = tracker
        .take(now(), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker
        .land(taken.unit.id, taken.candidate.id, &fixture.merged, now())
        .unwrap();
    drop(store);
    assert_eq!(
        fixture.cuts(&asks(KEY, "landed")).landed.as_ref(),
        Some(&fixture.merged)
    );
}

#[test]
fn only_a_push_that_landed_counts_as_a_landing_by_the_lane_itself() {
    let fixture = Fixture::new();
    let claim = fixture.works(KEY, &issue(None));
    let push = |commit: &str, result: Value| {
        fixture.journals(
            claim.unit.id,
            claim.attempt,
            "push",
            &json!({"commit": commit, "onto": fixture.base}),
            &result,
        );
    };
    push(&fixture.candidate, json!({"push": "moved"}));
    assert_eq!(fixture.cuts(&asks(KEY, "moved")).landed, None);
    push(&fixture.merged, json!({"push": "landed", "already": false}));
    assert_eq!(
        fixture.cuts(&asks(KEY, "landed")).landed.as_ref(),
        Some(&fixture.merged)
    );
}

#[test]
fn a_sibling_cut_into_the_other_split_is_refused_and_both_cases_are_named() {
    let fixture = Fixture::new();
    fixture.works(KEY, &issue(Some(3)));
    fixture.works(SIBLING, &issue(Some(3)));
    let first = fixture.cuts(&Cut {
        split: Some(Split::HeldOut),
        ..asks(KEY, "first")
    });
    assert_eq!(first.split, Split::HeldOut);
    assert_eq!(assigned_split(PARENT), Split::Development);
    let by_the_hash = asks(SIBLING, "second");
    let by_hand = Cut {
        split: Some(Split::Development),
        ..by_the_hash
    };
    for asked in [by_the_hash, by_hand] {
        let said = fixture.refused(&asked);
        assert!(
            said.contains(&format!("{TITLE} (first)"))
                && said.contains(&format!("{TITLE} (second)")),
            "{said}"
        );
    }
    fixture.cuts(&Cut {
        split: Some(Split::HeldOut),
        ..by_the_hash
    });
}

#[test]
fn a_taken_id_and_one_that_is_no_file_stem_are_refused() {
    let fixture = Fixture::new();
    fixture.works(KEY, &issue(None));
    fixture.cuts(&asks(KEY, ID));
    let said = fixture.refused(&asks(KEY, ID));
    assert!(said.contains("already exists"), "{said}");
    for id in ["../up", "Greet", "greet_all", ""] {
        let said = fixture.refused(&asks(KEY, id));
        assert!(said.contains("is not a case id"), "{said}");
    }
}

#[test]
fn a_unit_with_no_finished_gather_and_one_never_worked_are_refused() {
    let fixture = Fixture::new();
    let claim = fixture.claims(KEY);
    fixture.starts(&claim, &fixture.base);
    let said = fixture.refused(&asks(KEY, ID));
    assert!(said.contains("no finished gather"), "{said}");
    let said = fixture.refused(&asks(SIBLING, ID));
    assert!(said.contains("holds no attempt 1"), "{said}");
}

#[test]
fn a_parent_the_journal_does_not_name_is_asked_for_and_never_taken_for_none() {
    let fixture = Fixture::new();
    let mut left_out = issue(None);
    left_out["reasonForRequestNotWorkToDo"] = json!({"parentUnread": {"why": "left out"}});
    fixture.works(KEY, &left_out);
    let claim = fixture.claims(SIBLING);
    fixture.starts(&claim, &fixture.base);
    fixture.gathers(&claim, "notes.md", "no issue here");
    for unit in [KEY, SIBLING] {
        let said = fixture.refused(&asks(unit, ID));
        assert!(said.contains("--goal"), "{said}");
    }
    let made = fixture.cuts(&Cut {
        goal: Some(PARENT),
        ..asks(KEY, ID)
    });
    assert_eq!(made.goal, PARENT);
}

#[test]
fn a_unit_that_is_no_github_issue_gives_its_own_title_and_key() {
    let fixture = Fixture::new();
    let claim = fixture.claims("toy/greet");
    fixture.starts(&claim, &fixture.base);
    fixture.gathers(&claim, "inputs.md", "Greet.");
    let made = fixture.cuts(&asks("toy/greet", ID));
    assert_eq!(
        (made.title.as_str(), made.goal.as_str()),
        (UNIT_TITLE, "toy/greet")
    );
}

#[test]
fn units_that_used_one_key_are_told_apart_by_the_base() {
    let fixture = Fixture::new();
    let first = fixture.works(KEY, &issue(None));
    fixture.lands_by_pull_request(&first, &json!(fixture.merged));
    fixture
        .store()
        .sql()
        .unwrap()
        .execute_batch("UPDATE unit SET state = 'done', holder = NULL, lease_until = NULL")
        .unwrap();
    let again = fixture.claims(KEY);
    assert_ne!(again.unit.id, first.unit.id);
    fixture.starts(&again, &fixture.merged);
    fixture.gathers(&again, "assignment.json", &issue(None).to_string());
    let said = fixture.refused(&asks(KEY, ID));
    assert!(
        said.contains(&fixture.base) && said.contains(&fixture.merged),
        "{said}"
    );
    let at = |id, base| {
        fixture.cuts(&Cut {
            base: Some(base),
            ..asks(KEY, id)
        })
    };
    assert_eq!(
        at("first", &fixture.base).landed.as_ref(),
        Some(&fixture.merged)
    );
    assert_eq!(at("again", &fixture.merged).landed, None);
}

#[test]
fn a_landing_before_the_attempt_that_is_cut_is_not_its_answer() {
    let fixture = Fixture::new();
    let claim = fixture.works(KEY, &issue(None));
    fixture.lands_by_pull_request(&claim, &json!(fixture.merged));
    let later = Claim {
        attempt: 2,
        ..claim
    };
    fixture.starts(&later, &fixture.merged);
    fixture.gathers(&later, "assignment.json", &issue(None).to_string());
    let made = fixture.cuts(&Cut {
        attempt: 2,
        ..asks(KEY, ID)
    });
    assert_eq!((made.base, made.landed), (fixture.merged.clone(), None));
}

fn commented(comment: &str) -> Value {
    let mut told = issue(None);
    told["comments"] = json!([comment]);
    told
}

fn in_words(made: &CutCase) -> Vec<String> {
    made.choices
        .iter()
        .map(|choice| choice.in_words())
        .collect()
}

#[test]
fn a_file_gathered_again_after_the_first_session_began_is_held_as_that_session_was_given_it() {
    const LATER: &str = "Written after the take: greet twice.";
    let fixture = Fixture::new();
    let given = issue(Some(3)).to_string();
    let claim = fixture.works(KEY, &issue(Some(3)));
    let mut changed = commented(LATER);
    changed["title"] = json!("Greet twice");
    fixture.gathers(&claim, "assignment.json", &changed.to_string());
    fixture.gathers(&claim, "judge-changes.txt", "one file changed");
    fixture.has_a_session(&claim, &json!({"prompt": "Greet it again."}));
    fixture.gathers(&claim, "judge-changes.txt", "two files changed");
    fixture.gathers(&claim, "updates.json", LATER);

    let made = fixture.cuts(&asks(KEY, ID));
    assert_eq!((made.title.as_str(), made.goal.as_str()), (TITLE, PARENT));
    assert_eq!(
        in_words(&made),
        [
            format!(
                "assignment.json was gathered 2 times, and the case keeps gather 1 ({} bytes)",
                given.len()
            ),
            String::from(
                "judge-changes.txt was gathered 2 times, only after the first session began, so the case leaves it out"
            ),
            String::from(
                "updates.json was gathered only after the first session began, so the case leaves it out"
            ),
        ]
    );
    assert_eq!(
        fixture.materializes(ID),
        BTreeMap::from([(String::from("assignment.json"), given)])
    );
}

#[test]
fn a_file_gathered_twice_before_the_first_session_is_held_as_the_last_gather_left_it() {
    let fixture = Fixture::new();
    let claim = fixture.claims(KEY);
    fixture.starts(&claim, &fixture.base);
    fixture.gathers(&claim, "assignment.json", &issue(None).to_string());
    let last = commented("Greet loudly.").to_string();
    fixture.gathers(&claim, "assignment.json", &last);
    fixture.has_a_session(
        &claim,
        &json!({"prompt": "p", "read_first": [{"name": "assignment.json", "bytes": last.len()}]}),
    );
    let made = fixture.cuts(&asks(KEY, ID));
    assert_eq!(
        in_words(&made),
        [format!(
            "assignment.json was gathered 2 times, and the case keeps gather 2 ({} bytes)",
            last.len()
        )]
    );
    assert_eq!(fixture.materializes(ID)["assignment.json"], last);
}

#[test]
fn an_attempt_whose_first_sessions_content_cannot_be_told_is_refused_with_the_reason() {
    let fixture = Fixture::new();
    let no_session = fixture.claims(KEY);
    fixture.starts(&no_session, &fixture.base);
    fixture.gathers(&no_session, "assignment.json", &issue(None).to_string());
    fixture.gathers(
        &no_session,
        "assignment.json",
        &commented("Greet loudly.").to_string(),
    );
    let said = fixture.refused(&asks(KEY, ID));
    assert!(
        said.contains("assignment.json more than once with different content")
            && said.contains("no session step")
            && said.contains("cannot be told"),
        "{said}"
    );

    let told_another = fixture.claims(SIBLING);
    fixture.starts(&told_another, &fixture.base);
    fixture.gathers(&told_another, "assignment.json", "{}");
    fixture.has_a_session(
        &told_another,
        &json!({"prompt": "p", "read_first": [
            {"name": "assignment.json", "bytes": 2},
            {"name": "notes.md", "bytes": 5},
        ]}),
    );
    fixture.gathers(&told_another, "notes.md", "later");
    let said = fixture.refused(&asks(SIBLING, ID));
    assert!(
        said.contains("told notes.md has 5 bytes")
            && said.contains("no gather of it before that session")
            && said.contains("cannot be told"),
        "{said}"
    );
}
