#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use py_to_rs_factory::{GENERATOR, Recording};
use serde_json::{Value, json};
use test_services::command_in_world;

const ALL_CURRENT: i32 = 0;
const NOT_ALL_CURRENT: i32 = 1;
const COULD_NOT_COMPARE: i32 = 75;

const INIT: &str = "kit/__init__.py";
const NUMBERS: &str = "kit/numbers.py";
const TEXTS: &str = "kit/texts.py";
const DOUBLED: &str = "kit.doubled.doubled";
const SHOWN: &str = "kit.shown.shown";
const ALONE: &str = "kit.alone.alone";

const LIBRARY: [(&str, &str); 6] = [
    (INIT, ""),
    (NUMBERS, "def double(given):\n    return given * 2\n"),
    (TEXTS, "def show(given):\n    return str(given)\n"),
    (
        "kit/doubled.py",
        "from .numbers import double\n\ndef doubled(given: int):\n    return double(given)\n",
    ),
    (
        "kit/shown.py",
        "from .numbers import double\nfrom .texts import show\n\ndef shown(given: int):\n    return show(double(given))\n",
    ),
    ("kit/alone.py", "def alone(given: int):\n    return given\n"),
];

type Standings = BTreeMap<String, Value>;

struct Recorded {
    dir: tempfile::TempDir,
}

impl Recorded {
    fn now() -> Recorded {
        let recorded = Recorded {
            dir: tempfile::tempdir().unwrap(),
        };
        for (path, contents) in LIBRARY {
            recorded.write(&format!("src/{path}"), contents);
        }
        let made = recorded
            .command(&[
                "record",
                "kit.alone:alone",
                "kit.doubled:doubled",
                "kit.shown:shown",
                "--cases",
                "3",
            ])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        recorded
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, contents: &str) {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn edit(&self, file: &str) {
        let name = format!("src/{file}");
        let before = std::fs::read_to_string(self.path(&name)).unwrap();
        self.write(&name, &format!("{before}\nRATE = 3\n"));
    }

    fn rewrite(&self, recording: &str, change: fn(&mut Recording)) {
        let name = format!("recorded/{recording}");
        let written = std::fs::read_to_string(self.path(&name)).unwrap();
        let mut read = Recording::read(&written).unwrap();
        change(&mut read);
        self.write(&name, &read.written());
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_py-to-rs-factory"), self.dir.path());
        command
            .args(args)
            .args(["--library", "src"])
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.path("state"));
        command
    }

    #[track_caller]
    fn standings(&self, exit_code: i32) -> Standings {
        standings(self.command(&["--json", "stale"]), exit_code)
    }
}

#[track_caller]
fn standings(mut command: Command, exit_code: i32) -> Standings {
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(exit_code), "{output:?}");
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    rows.into_iter()
        .map(|mut row| {
            let row = row.as_object_mut().unwrap();
            let file = row.remove("file").unwrap();
            let name = file.as_str().unwrap().strip_prefix("recorded/").unwrap();
            row.remove("original").unwrap();
            (String::from(name), Value::Object(row.clone()))
        })
        .collect()
}

fn said(output: &Output) -> String {
    String::from_utf8([output.stdout.clone(), output.stderr.clone()].concat()).unwrap()
}

fn current() -> Value {
    json!({"standing": "current"})
}

fn out_of_date(reasons: &[Value]) -> Value {
    json!({"standing": "out_of_date", "reasons": reasons})
}

fn changed(path: &str) -> Value {
    json!({"changed": "file", "path": path})
}

fn function_gone(original: &str) -> Value {
    json!({"changed": "function_gone", "original": original})
}

fn each(alone: Value, doubled: Value, shown: Value) -> Standings {
    [(ALONE, alone), (DOUBLED, doubled), (SHOWN, shown)]
        .map(|(name, standing)| (String::from(name), standing))
        .into()
}

fn contents_under(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| match path.is_dir() {
            true => contents_under(&path),
            false => BTreeMap::from([(path.clone(), std::fs::read(&path).unwrap())]),
        })
        .collect()
}

#[test]
fn an_edit_to_one_file_marks_the_recordings_that_name_it_and_no_other() {
    let recorded = Recorded::now();
    assert_eq!(
        recorded.standings(ALL_CURRENT),
        each(current(), current(), current())
    );
    recorded.edit(TEXTS);
    assert_eq!(
        recorded.standings(NOT_ALL_CURRENT),
        each(current(), current(), out_of_date(&[changed(TEXTS)]))
    );
    recorded.edit(NUMBERS);
    assert_eq!(
        recorded.standings(NOT_ALL_CURRENT),
        each(
            current(),
            out_of_date(&[changed(NUMBERS)]),
            out_of_date(&[changed(NUMBERS), changed(TEXTS)])
        )
    );
}

#[test]
fn a_file_no_recording_names_marks_none_and_the_file_all_name_marks_all() {
    let recorded = Recorded::now();
    recorded.write("src/kit/unrelated.py", "RATE = 3\n");
    assert_eq!(
        recorded.standings(ALL_CURRENT),
        each(current(), current(), current())
    );
    recorded.edit(INIT);
    let marked = || out_of_date(&[changed(INIT)]);
    assert_eq!(
        recorded.standings(NOT_ALL_CURRENT),
        each(marked(), marked(), marked())
    );
}

#[test]
fn an_edit_that_no_longer_parses_marks_only_the_recordings_that_name_the_file() {
    for broken in ["def show(:\n", "# coding: no-such-coding\n", "(\0)\n"] {
        let recorded = Recorded::now();
        recorded.write(&format!("src/{TEXTS}"), broken);
        assert_eq!(
            recorded.standings(NOT_ALL_CURRENT),
            each(current(), current(), out_of_date(&[changed(TEXTS)])),
            "{broken:?}"
        );
        let refused = recorded.command(&["record"]).output().unwrap();
        assert_eq!(refused.status.code(), Some(75), "{refused:?}");
        assert!(said(&refused).contains(TEXTS), "{refused:?}");
    }
}

#[test]
fn a_file_that_is_gone_is_the_reason() {
    let recorded = Recorded::now();
    std::fs::remove_file(recorded.path(&format!("src/{TEXTS}"))).unwrap();
    assert_eq!(
        recorded.standings(NOT_ALL_CURRENT),
        each(
            current(),
            current(),
            out_of_date(&[json!({"changed": "file_gone", "path": TEXTS})])
        )
    );
}

#[test]
fn a_new_file_that_takes_the_place_of_a_named_one_is_the_reason() {
    let recorded = Recorded::now();
    recorded.write(
        "src/kit/texts/__init__.py",
        "def show(given):\n    return ''\n",
    );
    recorded.write(
        "src/kit/alone/__init__.py",
        "def other(given: int):\n    return 0\n",
    );
    assert_eq!(
        recorded.standings(NOT_ALL_CURRENT),
        each(
            out_of_date(&[function_gone("kit.alone:alone")]),
            current(),
            out_of_date(&[
                json!({"changed": "file_newly_reached", "path": "kit/texts/__init__.py"})
            ])
        )
    );
}

#[test]
fn a_function_that_is_gone_is_named_beside_every_other_changed_input() {
    let recorded = Recorded::now();
    for package in ["alone", "doubled"] {
        recorded.write(
            &format!("src/kit/{package}/__init__.py"),
            "def other(given: int):\n    return 0\n",
        );
    }
    recorded.edit(NUMBERS);
    recorded.rewrite(ALONE, |recording| recording.generator = GENERATOR + 1);
    let of_generator = json!({"changed": "generator", "recorded": GENERATOR + 1, "now": GENERATOR});
    assert_eq!(
        recorded.standings(NOT_ALL_CURRENT),
        each(
            out_of_date(&[function_gone("kit.alone:alone"), of_generator]),
            out_of_date(&[changed(NUMBERS), function_gone("kit.doubled:doubled")]),
            out_of_date(&[changed(NUMBERS)])
        )
    );
    let words = said(&recorded.command(&["stale"]).output().unwrap());
    let line = format!(
        "out of date: recorded/{DOUBLED}: {NUMBERS} changed; kit.doubled:doubled is no longer found in the library\n"
    );
    assert!(words.contains(&line), "{words}");
}

#[test]
fn a_function_its_own_file_no_longer_gives_is_named_beside_that_file() {
    let file = "kit/alone.py";
    for (contents, of_file) in [
        (Some("def other(given: int):\n    return 0\n"), "file"),
        (Some("def alone(:\n"), "file"),
        (None, "file_gone"),
    ] {
        let recorded = Recorded::now();
        match contents {
            Some(contents) => recorded.write(&format!("src/{file}"), contents),
            None => std::fs::remove_file(recorded.path(&format!("src/{file}"))).unwrap(),
        }
        assert_eq!(
            recorded.standings(NOT_ALL_CURRENT),
            each(
                out_of_date(&[
                    json!({"changed": of_file, "path": file}),
                    function_gone("kit.alone:alone")
                ]),
                current(),
                current()
            ),
            "{contents:?}"
        );
    }
}

#[test]
fn another_python_marks_every_recording_and_is_named_beside_an_edited_file() {
    let recorded = Recorded::now();
    recorded.edit(TEXTS);
    let written = std::fs::read_to_string(recorded.path(&format!("recorded/{ALONE}"))).unwrap();
    let python = Recording::read(&written).unwrap().python;
    let found = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let real = String::from_utf8(found.stdout).unwrap();
    let bin = recorded.path("bin");
    std::fs::create_dir(&bin).unwrap();
    os::write_program(
        bin.join("python3"),
        format!(
            "#!/bin/sh\nexec {} -c 'import platform, runpy, sys\nplatform.python_version = lambda: \"9.8.7\"\nsys.argv = sys.argv[3:]\nrunpy.run_path(sys.argv[0], run_name=\"__main__\")' \"$@\"\n",
            real.trim()
        ),
    )
    .unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let path = std::env::join_paths([bin].into_iter().chain(std::env::split_paths(&path)));
    let mut command = recorded.command(&["--json", "stale"]);
    command.env("PATH", path.unwrap());
    let another = json!({"changed": "python", "recorded": python, "now": "9.8.7"});
    let marked = || out_of_date(std::slice::from_ref(&another));
    assert_eq!(
        standings(command, NOT_ALL_CURRENT),
        each(
            marked(),
            marked(),
            out_of_date(&[changed(TEXTS), another.clone()])
        )
    );
}

#[test]
fn another_unicode_version_and_another_generator_are_each_named() {
    let recorded = Recorded::now();
    recorded.rewrite(ALONE, |recording| recording.unicode = String::from("1.1"));
    recorded.rewrite(DOUBLED, |recording| recording.generator = GENERATOR + 1);
    recorded.rewrite(SHOWN, |recording| {
        recording.unicode = String::from("1.1");
        recording.generator = GENERATOR + 1;
    });
    let found = Command::new("python3")
        .args([
            "-c",
            "import unicodedata; print(unicodedata.unidata_version)",
        ])
        .output()
        .unwrap();
    let unicode = String::from_utf8(found.stdout).unwrap();
    let of_unicode = json!({"changed": "unicode", "recorded": "1.1", "now": unicode.trim()});
    let of_generator = json!({"changed": "generator", "recorded": GENERATOR + 1, "now": GENERATOR});
    assert_eq!(
        recorded.standings(NOT_ALL_CURRENT),
        each(
            out_of_date(std::slice::from_ref(&of_unicode)),
            out_of_date(std::slice::from_ref(&of_generator)),
            out_of_date(&[of_unicode.clone(), of_generator.clone()])
        )
    );
}

#[test]
fn a_file_without_a_whole_header_is_unknown_and_the_others_are_still_compared() {
    let recorded = Recorded::now();
    let whole = std::fs::read_to_string(recorded.path(&format!("recorded/{ALONE}"))).unwrap();
    let lines: Vec<&str> = whole.lines().collect();
    let cases_at = lines
        .iter()
        .position(|line| line.starts_with("cases "))
        .unwrap();
    for missing in 0..=cases_at {
        let mut rest = lines.clone();
        rest.remove(missing);
        recorded.write(
            &format!("recorded/without/{missing}"),
            &format!("{}\n", rest.join("\n")),
        );
    }
    recorded.write(
        "recorded/without/all",
        &format!("{}\n", lines[cases_at + 1..].join("\n")),
    );
    recorded.write("recorded/without/anything", "");
    recorded.write(
        "recorded/without/this_format",
        &whole.replacen("recording 1", "recording 2", 1),
    );
    std::fs::write(recorded.path("recorded/without/text"), [0xff, 0xfe]).unwrap();
    let (without, whole): (Standings, Standings) = recorded
        .standings(NOT_ALL_CURRENT)
        .into_iter()
        .partition(|(name, _)| name.starts_with("without/"));
    assert_eq!(whole, each(current(), current(), current()));
    assert_eq!(without.len(), cases_at + 5);
    for (name, standing) in without {
        assert_eq!(standing["standing"], "unknown", "{name}: {standing}");
        assert_ne!(standing["why"], "", "{name}");
    }
}

#[test]
fn the_words_name_each_recording_and_every_reason_and_no_file_is_changed() {
    let recorded = Recorded::now();
    recorded.edit(NUMBERS);
    recorded.edit(TEXTS);
    recorded.write(&format!("recorded/{ALONE}"), "");
    let folders = || ["src", "recorded"].map(|folder| contents_under(&recorded.path(folder)));
    let before = folders();
    let output = recorded.command(&["stale"]).output().unwrap();
    assert_eq!(output.status.code(), Some(NOT_ALL_CURRENT), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "unknown: recorded/{ALONE}: line 1 of its header should be \"recording ...\"\nout of date: recorded/{DOUBLED}: {NUMBERS} changed\nout of date: recorded/{SHOWN}: {NUMBERS} changed; {TEXTS} changed\n"
        )
    );
    assert_eq!(before, folders());
}

#[test]
fn a_folder_with_no_recording_is_not_called_current() {
    let recorded = Recorded::now();
    std::fs::create_dir(recorded.path("empty")).unwrap();
    for (folder, why) in [("empty", "holds no recording"), ("missing", "No such file")] {
        let output = recorded
            .command(&["stale", "--recorded", folder])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(COULD_NOT_COMPARE), "{output:?}");
        assert!(said(&output).contains(why), "{output:?}");
    }
}
