#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use rusqlite::Connection;
use tempfile::TempDir;
use test_services::{command_in_world, until_the_digest_of_can_be_kept};

const WF: &str = env!("CARGO_BIN_EXE_wf-without-guides");

struct World {
    root: TempDir,
    cache: PathBuf,
}

impl World {
    fn new() -> World {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        until_the_digest_of_can_be_kept(Path::new(WF)).unwrap();
        let made = command_in_world("git", root.path())
            .args(["init", "-q"])
            .current_dir(root.path())
            .status();
        assert!(made.unwrap().success());
        std::fs::write(root.path().join("wf.toml"), "format = 1\n").unwrap();
        World { root, cache }
    }

    fn adds_a_unit(&self, state: &str) {
        let added = self
            .command(state, &["tracker", "add", "one"])
            .output()
            .unwrap();
        assert!(added.status.success(), "{added:?}");
    }

    fn asks_for_its_build(&self, state: &str) -> Command {
        self.adds_a_unit(state);
        assert_eq!(self.whole_reads(state), [], "{state}");
        self.command(state, &["status"])
    }

    fn command(&self, state: &str, args: &[&str]) -> Command {
        let mut command =
            support::apart_from_a_surrounding_factory(Path::new(WF), self.root.path());
        command
            .args(args)
            .current_dir(self.root.path())
            .env("HOME", self.root.path())
            .env("WF_STATE_DIR", self.root.path().join(state))
            .env("XDG_CACHE_HOME", &self.cache);
        command
    }

    fn whole_reads(&self, state: &str) -> Vec<(String, i64)> {
        Connection::open(self.root.path().join(state).join("log.db"))
            .unwrap()
            .prepare(
                "SELECT json_extract(fields, '$.build'), json_extract(fields, '$.bytes')
                 FROM event WHERE name = 'build.hashed' ORDER BY id",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

fn whole_read_of_wf() -> (String, i64) {
    let build = os::Build::of_file(Path::new(WF)).unwrap();
    let bytes = i64::try_from(std::fs::metadata(WF).unwrap().len()).unwrap();
    (build.hex().to_owned(), bytes)
}

#[test]
fn a_command_that_opens_the_state_and_asks_for_no_build_does_not_read_the_executable() {
    let world = World::new();
    world.adds_a_unit("state");
    assert_eq!(world.whole_reads("state"), []);
    assert!(!world.cache.exists());
}

#[test]
fn a_second_start_of_an_unchanged_executable_does_not_read_it_whole() {
    let world = World::new();
    for (state, reads) in [("first", vec![whole_read_of_wf()]), ("second", vec![])] {
        let output = world.asks_for_its_build(state).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(world.whole_reads(state), reads, "{state}");
    }
}

#[test]
fn a_command_whose_digest_cannot_be_kept_reads_the_executable_and_works_as_before() {
    let world = World::new();
    std::fs::write(&world.cache, "a file where the cache folder goes").unwrap();
    for state in ["first", "second"] {
        let output = world.asks_for_its_build(state).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(world.whole_reads(state), [whole_read_of_wf()], "{state}");
    }
}

#[test]
fn processes_that_start_at_once_all_get_the_right_digest_and_leave_one_that_is_right() {
    let world = World::new();
    let states = ["a", "b", "c", "d"];
    let mut ready = states.map(|state| world.asks_for_its_build(state));
    let started = ready.each_mut().map(|command| command.spawn().unwrap());
    for mut process in started {
        assert!(process.wait().unwrap().success());
    }
    let reads: Vec<_> = states
        .iter()
        .flat_map(|state| world.whole_reads(state))
        .collect();
    assert!(!reads.is_empty());
    assert!(
        reads.iter().all(|read| *read == whole_read_of_wf()),
        "{reads:?}"
    );

    let kept: Vec<_> = std::fs::read_dir(world.cache.join("wf/builds"))
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    let [kept] = &kept[..] else {
        panic!("one executable leaves one digest: {kept:?}");
    };
    assert!(kept.contains(&whole_read_of_wf().0), "{kept}");
    assert!(
        world
            .asks_for_its_build("after")
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(world.whole_reads("after"), []);
}
