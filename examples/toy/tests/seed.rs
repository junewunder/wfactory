#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use test_services::command_in_world;

fn toy_seed(dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_toy-seed"), dir)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn assert_names_every_function(said: &str) {
    for function in toy::every_function() {
        assert!(said.contains(function.name), "{}: {said}", function.name);
    }
}

#[test]
fn help_prints_the_usage_and_the_functions_and_seeds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    for flag in ["--help", "-h"] {
        let output = toy_seed(dir.path(), &[flag]);
        let said = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{flag}: {said}");
        assert!(said.contains("Usage: toy-seed <DIR> [FUNCTION]"), "{said}");
        assert_names_every_function(&said);
        assert_eq!(entries(dir.path()), [""; 0], "{flag}");
    }
}

#[test]
fn a_command_line_it_cannot_take_is_refused_before_anything_is_written() {
    let dir = tempfile::tempdir().unwrap();
    for (args, why) in [
        (&[][..], "Usage: toy-seed <DIR> [FUNCTION]"),
        (&["--hlep"], "unexpected argument '--hlep'"),
        (&["world", "slugfy"], "invalid value 'slugfy'"),
        (&["world", "clamp", "slugfy"], "invalid value 'slugfy'"),
    ] {
        let output = toy_seed(dir.path(), args);
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success(), "{args:?}: {said}");
        assert!(said.contains(why), "{args:?}: {said}");
        if args != ["--hlep"] {
            assert_names_every_function(&said);
        }
        assert_eq!(entries(dir.path()), [""; 0], "{args:?}");
    }
}

#[test]
fn a_directory_that_holds_a_seeded_toy_is_refused_with_both_ways_on_and_left_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let first = toy_seed(dir.path(), &["world", "clamp"]);
    assert!(first.status.success(), "{first:?}");
    let world = dir.path().join("world");
    let refused_for = |held: &str| {
        let before = entries(&world);
        let output = toy_seed(dir.path(), &["world", "roman"]);
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success(), "{said}");
        for part in [
            &format!("world already holds {held},"),
            "name another directory",
            "remove world first",
        ] {
            assert!(said.contains(part), "no \"{part}\" in: {said}");
        }
        assert_eq!(entries(&world), before);
    };
    refused_for("origin.git and repo");
    assert!(!world.join("repo/src/toy/roman.py").exists());
    std::fs::remove_dir_all(world.join("origin.git")).unwrap();
    refused_for("repo");
}
