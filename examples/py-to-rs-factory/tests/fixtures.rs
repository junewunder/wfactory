#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use py_to_rs_factory::{FUNCTIONS, Function, Port, Ports};
use test_services::command_in_world;

fn ported() -> impl Iterator<Item = (&'static Function, &'static Ports)> {
    const { &FUNCTIONS }
        .iter()
        .filter_map(|function| Some((function, function.ports.as_ref()?)))
}

fn every_port(ports: &'static Ports) -> impl Iterator<Item = &'static Port> {
    ports
        .right
        .iter()
        .chain(ports.wrong.iter().map(|wrong| &wrong.port))
}

#[test]
fn only_the_function_that_reads_the_clock_has_no_right_and_wrong_ports() {
    let without: Vec<&str> = FUNCTIONS
        .iter()
        .filter(|function| {
            function
                .ports
                .as_ref()
                .is_none_or(|ports| ports.right.is_empty() || ports.wrong.is_empty())
        })
        .map(|function| function.name)
        .collect();
    assert_eq!(without, ["days_since"]);
}

#[test]
fn ports_of_one_function_have_its_signature_and_names_of_their_own_and_wrong_ones_say_why() {
    for (function, ports) in ported() {
        let names: Vec<&str> = every_port(ports).map(|port| port.name).collect();
        let distinct: BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(distinct.len(), names.len(), "{}: {names:?}", function.name);
        for port in every_port(ports) {
            assert!(
                port.code.contains(&format!("{} {{\n", ports.signature)),
                "{} `{}` does not have the signature {}",
                function.name,
                port.name,
                ports.signature
            );
        }
        for wrong in ports.wrong {
            assert!(wrong.mistake.ends_with('.'), "{wrong:?}");
        }
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().is_none_or(|name| name != ".git"))
        .flat_map(|path| {
            if path.is_dir() {
                files_under(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

#[test]
fn a_seeded_repository_holds_the_library_and_no_line_of_a_port_or_word_of_a_mistake() {
    let dir = tempfile::tempdir().unwrap();
    let seeded = command_in_world(env!("CARGO_BIN_EXE_py-to-rs-seed"), dir.path())
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(seeded.status.success(), "{seeded:?}");
    let committed = Command::new("git")
        .args(["log", "--all", "--patch", "--format=%B"])
        .current_dir(dir.path().join("origin.git"))
        .output()
        .unwrap();
    assert!(committed.status.success(), "{committed:?}");
    let history = String::from_utf8(committed.stdout).unwrap();
    let repo = dir.path().join("repo");
    let mut world = history.clone();
    for file in files_under(&repo) {
        world.push_str(&file.display().to_string());
        world.push('\n');
        world.push_str(&std::fs::read_to_string(&file).unwrap());
    }
    for function in &FUNCTIONS {
        for line in function.source.lines().filter(|line| !line.is_empty()) {
            assert!(
                history.contains(&format!("+{line}\n")),
                "{}: {line}",
                function.name
            );
        }
    }
    for (function, ports) in ported() {
        for port in every_port(ports) {
            let holds_a_word = |line: &&str| line.contains(char::is_alphabetic);
            for line in port.code.lines().map(str::trim).filter(holds_a_word) {
                assert!(
                    !world.contains(line),
                    "the seeded repository holds a line of {}'s port `{}`, so a worker can copy it: {line}",
                    function.name,
                    port.name
                );
            }
        }
        for wrong in ports.wrong {
            assert!(
                !world.contains(wrong.mistake) && !world.contains(wrong.port.name),
                "the seeded repository tells a worker about a mistake: {}",
                wrong.mistake
            );
        }
    }
    let ran = Command::new("python3")
        .args(["-I", "-B", "-c"])
        .arg("import sys; sys.path.insert(0, 'src'); from catalogue.days_since import days_since; print(days_since('2000-01-01') > 9000)")
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "True\n", "{ran:?}");
}
