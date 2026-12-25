#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use serde_json::Value;
use test_services::command_in_world;

struct World {
    dir: tempfile::TempDir,
    repo: PathBuf,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let repo = toy::seed(&dir.path().join("world"), &["clamp"])
            .unwrap()
            .repo;
        World { dir, repo }
    }

    fn runs(&self, args: &[&str]) -> Value {
        let ran = command_in_world(env!("CARGO_BIN_EXE_toy"), self.dir.path())
            .arg("--json")
            .args(args)
            .env(toy::BACKUPS_ENV, "../nightly")
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap()
    }
}

fn folders_in(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    found.sort();
    found
}

#[test]
fn the_command_and_the_schedule_each_write_a_whole_folder_and_only_the_schedules_are_thinned_out() {
    let world = World::new();
    world.runs(&["schedule", "run", toy::FILE_UNWRITTEN]);
    let by_hand = world.runs(&["backup", "../by-hand"]);
    let nightly = world.repo.join("../nightly");
    let by_hand_too = world.runs(&["backup", "../nightly"]);
    for _ in 0..3 {
        world.runs(&["schedule", "run", "backup"]);
    }
    let found = folders_in(&nightly);
    assert_eq!(found.len(), 3, "{found:?}");
    let name = |made: &Value| {
        let path = PathBuf::from(made["path"].as_str().unwrap());
        path.file_name().unwrap().to_owned()
    };
    assert_eq!(found[0].file_name().unwrap(), name(&by_hand_too));
    let copy = world.repo.join("../by-hand").join(name(&by_hand));
    for folder in found.iter().chain([&copy]) {
        let units: i64 = rusqlite::Connection::open(folder.join("state.db"))
            .unwrap()
            .query_row("SELECT count(*) FROM unit", [], |row| row.get(0))
            .unwrap();
        assert_eq!(units, 1, "{folder:?}");
        assert!(folder.join("log.db").exists() && folder.join("backup.json").exists());
    }
    assert_eq!(by_hand["backup"]["factory"], "toy");
    let listed = world.runs(&["schedule", "list"]);
    let backup = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|scheduled| scheduled["function"] == "backup")
        .unwrap();
    assert!(backup["last"].is_object(), "{listed}");
    assert_eq!(backup["last"]["error"], Value::Null, "{listed}");
}
