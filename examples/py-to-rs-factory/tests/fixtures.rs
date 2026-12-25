#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../fixtures/mod.rs"]
mod fixtures;

use fixtures::catalogue::FUNCTIONS;
use fixtures::{Function, LIBRARIES, Port, Ports};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

fn seeded_with(args: &[&OsStr]) {
    let seeded = command_in_world(env!("CARGO_BIN_EXE_py-to-rs-seed"), Path::new(args[0]))
        .args(args)
        .output()
        .unwrap();
    assert!(seeded.status.success(), "{seeded:?}");
}

fn seed_run_in(dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_py-to-rs-seed"), dir)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn assert_names_every_library(said: &str) {
    for library in LIBRARIES {
        assert!(said.contains(library.name), "{}: {said}", library.name);
    }
}

fn assert_empty(dir: &Path, args: &[&str]) {
    let made: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert!(made.is_empty(), "{args:?} made {made:?}");
}

#[test]
fn help_prints_the_usage_and_the_libraries_and_seeds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    for flag in ["--help", "-h"] {
        let output = seed_run_in(dir.path(), &[flag]);
        let said = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{flag}: {said}");
        assert!(
            said.contains("Usage: py-to-rs-seed <DIR> [LIBRARY]"),
            "{said}"
        );
        assert_names_every_library(&said);
        assert_empty(dir.path(), &[flag]);
    }
}

#[test]
fn a_command_line_the_seeder_cannot_take_is_refused_before_anything_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let first = LIBRARIES[0].name;
    for (args, why, names_the_libraries) in [
        (&[][..], "Usage: py-to-rs-seed <DIR> [LIBRARY]", true),
        (&["--hlep"], "unexpected argument '--hlep'", false),
        (&["world", "nosuch"], "invalid value 'nosuch'", true),
        (
            &["world", first, "extra"],
            "unexpected argument 'extra'",
            false,
        ),
    ] {
        let output = seed_run_in(dir.path(), args);
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success(), "{args:?}: {said}");
        assert!(said.contains(why), "{args:?}: {said}");
        if names_the_libraries {
            assert_names_every_library(&said);
        }
        assert_empty(dir.path(), args);
    }
}

fn names_in(path: &str) -> impl Iterator<Item = &str> {
    path.split(['/', '.', ':']).filter(|name| !name.is_empty())
}

fn holds_word(text: &str, word: &str) -> bool {
    let is_part = |letter: char| letter.is_alphanumeric() || letter == '_';
    text.match_indices(word).any(|(at, _)| {
        !text[..at].ends_with(is_part) && !text[at + word.len()..].starts_with(is_part)
    })
}

#[test]
fn the_factorys_source_names_no_function_module_or_path_of_a_library_it_ports() {
    let factory = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sources: Vec<(PathBuf, String)> = ["src", "drivers"]
        .into_iter()
        .flat_map(|folder| files_under(&factory.join(folder)))
        .map(|path| (path.clone(), std::fs::read_to_string(path).unwrap()))
        .collect();
    assert!(sources.len() > 25, "{}", sources.len());
    for library in LIBRARIES {
        let originals = library.right.iter().map(|(original, _)| *original);
        let waived = library.waived.iter().map(|waived| waived.name);
        let mut words: BTreeSet<&str> = originals.chain(waived).flat_map(names_in).collect();
        words.extend(names_in(library.package));
        assert!(words.len() > 5, "{words:?}");
        for (path, text) in &sources {
            for word in &words {
                assert!(
                    !holds_word(text, word),
                    "{} names {word}, which belongs to the library {}: say it in that library's py-to-rs.toml",
                    path.display(),
                    library.name
                );
            }
            let ports = format!("{}/", library.ports);
            assert!(!text.contains(&ports), "{} names {ports}", path.display());
        }
    }
}

#[test]
fn a_seeded_repository_of_each_library_holds_no_source_of_the_factory_and_no_port() {
    for library in LIBRARIES {
        let dir = tempfile::tempdir().unwrap();
        seeded_with(&[dir.path().as_os_str(), OsStr::new(library.name)]);
        let repo = dir.path().join("repo");
        let mut held: Vec<String> = files_under(&repo)
            .iter()
            .map(|path| path.strip_prefix(&repo).unwrap().display().to_string())
            .collect();
        held.sort();
        let mut own: Vec<&str> = library.files.iter().map(|(path, _)| *path).collect();
        own.push(".gitignore");
        own.sort_unstable();
        assert_eq!(held, own);
        assert!(held.iter().all(|path| !path.ends_with(".rs")), "{held:?}");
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
    seeded_with(&[dir.path().as_os_str()]);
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
