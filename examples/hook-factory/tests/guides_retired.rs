#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Output;

use serde_json::{Value, json};
use test_services::command_in_world;
use wf::{SignedDuration, Timestamp};

const RECORD: &str = "guides/retired.toml";
const GREET: &str = "guides/greet.md";
const BECAUSE: &str = "The lint greets now.";
const DAYS_AGO_ADDED: i64 = 90;

struct World {
    dir: tempfile::TempDir,
    now: Timestamp,
}

#[allow(clippy::disallowed_methods)]
fn now() -> Timestamp {
    Timestamp::now()
}

fn guide(paths: &str, body: &str) -> String {
    format!("+++\ncue = \"When it applies.\"\npaths = [\"{paths}\"]\n+++\n{body}\n")
}

fn day(at: Timestamp) -> String {
    at.to_string().split('T').next().unwrap().to_owned()
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            now: now(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.put(GREET, &guide("src/**", "Greet."));
        world.put("guides/part.md", &guide("src/**", "Part."));
        world.put("src/a.rs", "");
        world.commit_days_ago(DAYS_AGO_ADDED);
        world.git(&["checkout", "-q", "-b", "work"]);
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn days_ago(&self, days: i64) -> Timestamp {
        self.now - SignedDuration::from_hours(24 * days)
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.repo().join(file)).unwrap()
    }

    fn removes(&self, file: &str) {
        std::fs::remove_file(self.repo().join(file)).unwrap();
    }

    fn git(&self, args: &[&str]) {
        self.git_on(args, self.now);
    }

    fn git_on(&self, args: &[&str], day: Timestamp) {
        let ran = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(self.repo())
            .env("GIT_COMMITTER_DATE", day.to_string())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn commit_days_ago(&self, days: i64) {
        self.git(&["add", "-A"]);
        self.git_on(&["commit", "-q", "-m", "a change"], self.days_ago(days));
    }

    fn log_days_ago(&self, events: &[(i64, &str, Value)]) {
        std::fs::create_dir_all(self.at("state")).unwrap();
        let path = self.at("state/log.db");
        let (layer, guard) =
            logdb::open(&path, "fixture".into(), |error| panic!("{error}")).unwrap();
        test_log::captured_by(layer, || {
            for _ in events {
                tracing::info!(name: "fixture", "fixture");
            }
        });
        drop(guard);
        let log = rusqlite::Connection::open(&path).unwrap();
        for (days, name, fields) in events {
            let at = self.days_ago(*days).as_microsecond();
            let changed = log
                .execute(
                    "UPDATE event SET at = ?1, name = ?2, fields = ?3 WHERE id = (SELECT min(id) FROM event WHERE name = 'fixture')",
                    rusqlite::params![at, name, fields.to_string()],
                )
                .unwrap();
            assert_eq!(changed, 1);
        }
    }

    fn guides(&self, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path())
            .arg("guides")
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_GUIDES", "1")
            .output()
            .unwrap()
    }

    fn answers(&self, args: &[&str]) -> Value {
        let ran = self.guides(&[args, &["--json"]].concat());
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap()
    }

    fn retires(&self, name: &str, more: &[&str]) -> Value {
        let args = [&["retire", name, "--because", BECAUSE], more].concat();
        self.answers(&args)["entry"].clone()
    }

    fn passes(&self) {
        assert_eq!(self.answers(&["check"])["removals_checked"], true);
    }

    fn fails(&self, args: &[&str], says: &[&str]) {
        let ran = self.guides(args);
        assert!(!ran.status.success(), "{ran:?}");
        let said = String::from_utf8(ran.stderr).unwrap();
        for part in says {
            assert!(said.contains(part), "{part}: {said}");
        }
    }

    fn idle(&self) -> Vec<Value> {
        let listed = self.answers(&["list", "--idle", "60d"]);
        let idle = listed["idle"].as_array().unwrap();
        idle.iter()
            .map(|it| json!([it["guide"]["name"], it["why"]]))
            .collect()
    }
}

fn given(session: &str, guide: &str) -> Value {
    json!({ "session": session, "guide": guide })
}

#[test]
fn a_retired_guide_is_gone_with_its_counts_and_may_not_come_back() {
    let world = World::new();
    let mut a_persons_own = given("s4", "greet");
    a_persons_own["personal"] = json!("every_repo");
    world.log_days_ago(&[
        (50, "guide.delivered", given("s1", "greet")),
        (40, "guide.delivered", given("s1", "greet")),
        (30, "guide.delivered", given("s2", "greet")),
        (20, "guide.delivered", given("s3", "part")),
        (10, "guide.delivered", a_persons_own),
    ]);
    let entry = world.retires("greet", &["--replaced-by", "the lint greeting"]);
    let expected = json!({
        "name": "greet", "on": day(world.now), "because": BECAUSE,
        "replaced_by": "the lint greeting", "given_to_sessions": 2,
        "last_given": day(world.days_ago(30)), "log_began": day(world.days_ago(50)),
    });
    assert_eq!(entry, expected);
    assert!(!world.repo().join(GREET).exists());
    world.passes();
    world.retires("part", &[]);
    world.commit_days_ago(0);
    world.passes();
    let record = world.read(RECORD);
    assert_eq!(record.matches("[[retired]]").count(), 2, "{record}");
    assert!(record.contains("given_to_sessions = 2"), "{record}");

    world.put("web/guides/greet.md", &guide("src/**", "Greet anew."));
    let refused = [
        "web/guides/greet.md: a guide called greet was retired on",
        "The lint greets now (replaced by: the lint greeting)",
        RECORD,
    ];
    world.fails(&["check"], &refused);
    world.fails(&["retire", "greet", "--because", "Again."], &refused);
}

#[test]
fn a_guide_deleted_by_hand_fails_until_the_command_the_message_gives_is_run() {
    let world = World::new();
    world.removes(GREET);
    let told = "guides/greet.md: it is on main and gone here, with no entry in guides/retired.toml: run guides retire greet --because TEXT";
    world.fails(&["check"], &[told]);
    world.commit_days_ago(0);
    world.fails(&["check"], &[told]);
    world.retires("greet", &[]);
    world.passes();
}

#[test]
fn a_renamed_guide_passes_only_while_its_text_is_unchanged() {
    let world = World::new();
    world.git(&["mv", GREET, "guides/welcome.md"]);
    world.passes();
    world.commit_days_ago(0);
    world.passes();
    world.put("guides/welcome.md", &guide("src/**", "Something else."));
    world.fails(&["check"], &["guides retire greet"]);
    world.removes("guides/welcome.md");
    world.put(
        "web/guides/greet.md",
        &guide("src/**", "Moved and changed."),
    );
    world.passes();
}

#[test]
fn a_guide_the_default_branch_got_since_is_not_taken_for_gone() {
    let world = World::new();
    world.git(&["checkout", "-q", "main"]);
    world.put("guides/later.md", &guide("src/**", "Later."));
    world.commit_days_ago(0);
    world.git(&["checkout", "-q", "work"]);
    world.passes();
    world.git(&["branch", "-q", "-m", "main", "trunk"]);
    world.removes(GREET);
    let checked = world.answers(&["check"]);
    assert_eq!(checked["removals_checked"], false, "{checked}");
    let shown = String::from_utf8(world.guides(&["check"]).stdout).unwrap();
    assert!(shown.contains("does not have the branch main"), "{shown}");
}

#[test]
fn with_no_log_of_a_session_the_counts_are_unknown() {
    let world = World::new();
    world.passes();
    let entry = world.retires("greet", &[]);
    assert_eq!(
        json!([
            entry["given_to_sessions"],
            entry["last_given"],
            entry["log_began"]
        ]),
        json!(["unknown", "unknown", null])
    );
    world.passes();
}

#[test]
fn a_retirement_with_no_reason_or_no_guide_or_an_ignored_record_changes_nothing() {
    let world = World::new();
    for (args, says) in [
        (["retire", "greet", "--because", " "], "--because is empty"),
        (["retire", "gret", "--because", BECAUSE], "greet, part"),
    ] {
        world.fails(&args, &[says]);
    }
    world.put(".gitignore", "*.toml\n");
    let retire = ["retire", "greet", "--because", BECAUSE];
    world.fails(&retire, &["git ignores guides/retired.toml"]);
    assert!(world.repo().join(GREET).exists());
    assert!(!world.repo().join(RECORD).exists());
}

#[test]
fn a_guide_is_idle_when_nobody_got_it_in_the_time_or_its_paths_match_no_tracked_file() {
    let world = World::new();
    for (name, days) in [("offered", 80), ("named", 80), ("recent", 20)] {
        world.put(&format!("guides/{name}.md"), &guide("src/**", "Mind."));
        world.commit_days_ago(days);
    }
    world.put("guides/lost.md", &guide("gone/**", "Mind."));
    world.put("gone/untracked.rs", "");
    let lost = json!(["lost", ["paths_match_no_tracked_file"]]);
    assert_eq!(json!(world.idle()), json!([lost]), "no log of a session");

    world.log_days_ago(&[
        (70, "guide.delivered", given("s1", "greet")),
        (50, "guide.delivered", given("s2", "part")),
        (40, "guide.held_back", given("s3", "named")),
        (
            30,
            "arm.given",
            json!({"unit": 1, "attempt": 1, "guides": "x,offered"}),
        ),
    ]);
    let greet = json!(["greet", ["given_to_no_session"]]);
    assert_eq!(world.idle(), [greet, lost]);
    let shown = world.guides(&["list", "--idle", "60d"]);
    let shown = String::from_utf8(shown.stdout).unwrap();
    let since = format!("no session got it since {}", day(world.days_ago(60)));
    assert!(shown.contains(&since), "{shown}");
}
