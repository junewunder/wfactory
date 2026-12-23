#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use py_to_rs_factory::{Bench, FUNCTIONS, Function, Input, Port, Ports, Value, Verdict};

fn function(name: &str) -> &'static Function {
    const { &FUNCTIONS }
        .iter()
        .find(|function| function.name == name)
        .unwrap()
}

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
fn every_right_port_gives_the_librarys_answer_on_every_listed_input() {
    for (function, ports) in ported() {
        for right in ports.right {
            assert_eq!(
                Bench::default().judge(function, right.code, &ports.every_input()),
                Verdict::Same,
                "{} `{}`",
                function.name,
                right.name
            );
        }
    }
}

#[test]
fn every_wrong_port_differs_on_the_input_that_shows_its_mistake_and_on_no_ordinary_one() {
    for (function, ports) in ported() {
        assert!(!ports.ordinary.is_empty(), "{}", function.name);
        for wrong in ports.wrong {
            let mut inputs = ports.ordinary.to_vec();
            inputs.push(wrong.shown_by);
            let said = format!("{} `{}`: {}", function.name, wrong.port.name, wrong.mistake);
            match Bench::default().judge(function, wrong.port.code, &inputs) {
                Verdict::Different(differences) => {
                    let on: Vec<Input> = differences.iter().map(|found| found.input).collect();
                    assert_eq!(on, [wrong.shown_by], "{said} {differences:?}");
                }
                judged => panic!("{said} {judged:?}"),
            }
        }
    }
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
    let seeded = Command::new(env!("CARGO_BIN_EXE_py-to-rs-seed"))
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

fn why_it_could_not_run(bench: &Bench, port: &str, inputs: &[Input]) -> String {
    match bench.judge(function("page_count"), port, inputs) {
        Verdict::CouldNotRun { why } => why,
        judged => panic!("{judged:?}"),
    }
}

const SEVEN_BY_TWO: &[Input] = &[&[Value::Whole(7), Value::Whole(2)]];

fn right_page_count() -> &'static str {
    function("page_count").ports.as_ref().unwrap().right[0].code
}

#[test]
fn a_missing_python3_or_rustc_reads_could_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let no_python = Bench {
        python: dir.path().join("python3"),
        ..Bench::default()
    };
    let why = why_it_could_not_run(&no_python, right_page_count(), SEVEN_BY_TWO);
    assert!(why.contains("python3: "), "{why}");
    let no_rustc = Bench {
        rustc: dir.path().join("rustc"),
        ..Bench::default()
    };
    let why = why_it_could_not_run(&no_rustc, right_page_count(), SEVEN_BY_TWO);
    assert!(why.contains("rustc: "), "{why}");
}

#[test]
fn a_rustc_that_builds_nothing_reads_could_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let rustc = dir.path().join("rustc");
    os::write_program(
        &rustc,
        "#!/bin/sh\necho no toolchain is installed >&2\nexit 1\n",
    )
    .unwrap();
    let bench = Bench {
        rustc,
        ..Bench::default()
    };
    let why = why_it_could_not_run(&bench, right_page_count(), SEVEN_BY_TWO);
    assert!(why.contains("no toolchain is installed"), "{why}");
}

#[test]
fn no_inputs_reads_could_not_run() {
    let why = why_it_could_not_run(&Bench::default(), right_page_count(), &[]);
    assert!(why.contains("no inputs"), "{why}");
}

#[test]
fn a_port_that_does_not_build_or_panics_is_not_the_same() {
    let page_count = function("page_count");
    let judge = |port: &str| Bench::default().judge(page_count, port, SEVEN_BY_TWO);
    let unbuilt = judge("pub fn page_count(items: i64, per_page: i64) -> i64 {");
    assert!(
        matches!(&unbuilt, Verdict::DoesNotBuild { output } if output.contains("unclosed delimiter")),
        "{unbuilt:?}"
    );
    let panics = judge("pub fn page_count(_: i64, _: i64) -> i64 { panic!() }");
    assert!(
        matches!(&panics, Verdict::Different(found) if found[0].original == "whole 4" && found[0].port == "panics"),
        "{panics:?}"
    );
}
