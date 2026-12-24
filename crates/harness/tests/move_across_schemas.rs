#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use support::World;

const OLDER: &str = "run_stack_lander";
const ASSIGNMENT: &str = "assignment.json";
const GATHERED_BY_ANOTHER_BUILD: &str = "issue.json";

struct Moves {
    world: World,
}

impl Moves {
    fn with_units_that_gathered(names: &[&str]) -> Moves {
        let world = World::new();
        world.installs("gh", "exit 0");
        world.installs("claude", "exit 1");
        let moves = Moves { world };
        let at = jiff::Timestamp::UNIX_EPOCH;
        let earlier = os::Build::of(b"earlier");
        let mut store = store::Store::open(&moves.live(), uuid::Uuid::from_u128(1)).unwrap();
        let mut runs = tracker::Runs::new(&mut store);
        let up = tracker::Up {
            lanes: Some(1),
            ..tracker::Up::default()
        };
        let run = runs.up(&up, at).unwrap().run;
        runs.move_to_build(&run, &earlier, || at).unwrap();
        for (number, name) in (1..).zip(names) {
            let payload = json!({"repo": "o/r", "number": number});
            let mut tracker = tracker::Tracker::new(&mut store);
            let unit = tracker
                .add_unit(
                    &wf::NewUnit {
                        title: "Say hello",
                        kind: "issue",
                        payload: Some(&payload),
                        ..wf::NewUnit::default()
                    },
                    at,
                )
                .unwrap();
            let day = jiff::SignedDuration::from_hours(24);
            let claim = tracker.claim("lane-1", day, at).unwrap().unwrap();
            assert_eq!(claim.unit.id, unit);
            let tree = json!({"path": "/tree", "branch": "wf/unit", "base": "b", "head": "h"});
            for (seq, kind, input, result) in [
                (
                    0,
                    "workspace",
                    json!({"remote": "origin", "branch": "main"}),
                    Some(tree),
                ),
                (1, "gather", json!({ "name": name }), None),
            ] {
                let sql = store.sql().unwrap();
                sql.execute(
                    "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build)
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
                    params![
                        unit.0,
                        claim.attempt,
                        seq,
                        kind,
                        input.to_string(),
                        earlier.hex()
                    ],
                )
                .unwrap();
                if let Some(result) = result {
                    sql.execute(
                        "UPDATE effect SET result = ?1, ended_at = 0 WHERE id = last_insert_rowid()",
                        [result.to_string()],
                    )
                    .unwrap();
                }
            }
        }
        drop(store);
        store::rewrite_as_of(&moves.live(), OLDER).unwrap();
        Connection::open(moves.live())
            .unwrap()
            .execute("UPDATE run SET build_schema = ?1", [moves.schema()])
            .unwrap();
        moves
    }

    fn live(&self) -> PathBuf {
        self.world.at("state").join(wf::DATABASE_FILE)
    }

    fn schema(&self) -> i64 {
        Connection::open(self.live())
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn fates_said_by(&self, up: &[&str]) -> Vec<(i64, String)> {
        let words = [&["--json", "up"], up].concat();
        let output = self.world.usual(&words).output().unwrap();
        let said: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {output:?}"));
        said["in_flight"]
            .as_array()
            .unwrap()
            .iter()
            .map(|unit| {
                let fate = unit["fate"].as_str().unwrap();
                let why = unit["why"].as_str().unwrap_or_default();
                (unit["unit"].as_i64().unwrap(), format!("{fate} {why}"))
            })
            .collect()
    }

    fn copies_left(&self) -> usize {
        std::fs::read_dir(self.world.at("state"))
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with(".up-preview-")
            })
            .count()
    }
}

#[test]
fn up_and_its_dry_run_from_a_newer_schema_name_the_units_that_would_start_over_and_no_others() {
    let moves =
        Moves::with_units_that_gathered(&[ASSIGNMENT, GATHERED_BY_ANOTHER_BUILD, ASSIGNMENT]);
    let older = moves.schema();
    assert!(older < store::SCHEMA_VERSION);
    for up in [&["--dry-run"][..], &[]] {
        let fates = moves.fates_said_by(up);
        let [first, second, third] = &fates[..] else {
            panic!("{up:?}: not three units: {fates:#?}");
        };
        for (n, carries_on) in [(1, first), (3, third)] {
            assert_eq!(carries_on, &(n, "carries_on ".into()), "{up:?}");
        }
        assert!(
            second.0 == 2 && second.1.starts_with("handed_back "),
            "{up:?}: {second:?}"
        );
        assert_eq!(moves.schema(), older, "{up:?} leaves the run's database");
        assert_eq!(moves.copies_left(), 0, "{up:?} removes its copy");
    }
}
