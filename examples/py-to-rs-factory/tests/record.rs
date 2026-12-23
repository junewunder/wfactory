#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Output};

use py_to_rs_factory::{FUNCTIONS, GENERATOR, Kind, Recording, draw, write_library, written_input};
use sha2::{Digest, Sha256};

const FACTORY: &str = env!("CARGO_BIN_EXE_py-to-rs-factory");
const SAME: i32 = 0;
const DIFFERENT: i32 = 1;
const COULD_NOT_RUN: i32 = 75;

struct Desk {
    dir: tempfile::TempDir,
}

impl Desk {
    fn empty() -> Desk {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        Desk { dir }
    }

    fn with_the_fixtures() -> Desk {
        let desk = Desk::empty();
        write_library(desk.dir.path()).unwrap();
        desk
    }

    fn holding(python: &str) -> Desk {
        let desk = Desk::empty();
        desk.write("src/asked.py", python);
        desk
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, contents: &str) {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn command(&self, name: &str, args: &[&str]) -> Command {
        let mut command = Command::new(FACTORY);
        command
            .arg(name)
            .args(args)
            .args(["--library", "src"])
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.path("state"));
        command
    }

    fn record(&self, args: &[&str]) -> Said {
        Said::by(self.command("record", args))
    }

    fn recording(&self, original: &str) -> Recording {
        Recording::read(&self.written(original)).unwrap()
    }

    fn written(&self, original: &str) -> String {
        std::fs::read_to_string(self.path(&file_of(original))).unwrap()
    }

    fn compare(&self, original: &str, port: &str) -> Said {
        self.write("port.rs", port);
        Said::by(self.command(
            "compare",
            &[
                original,
                "--port",
                "port.rs",
                "--recording",
                &file_of(original),
            ],
        ))
    }
}

fn file_of(original: &str) -> String {
    format!("recorded/{}", original.replace(':', "."))
}

#[derive(Debug)]
struct Said {
    exit_code: Option<i32>,
    words: String,
}

impl Said {
    fn by(mut command: Command) -> Said {
        let Output {
            status,
            stdout,
            stderr,
        } = command.output().unwrap();
        Said {
            exit_code: status.code(),
            words: String::from_utf8([stdout, stderr].concat()).unwrap(),
        }
    }

    #[track_caller]
    fn exits(self, exit_code: i32) -> Said {
        assert_eq!(self.exit_code, Some(exit_code), "{}", self.words);
        self
    }

    #[track_caller]
    fn with(self, words: &str) -> Said {
        assert!(
            self.words.contains(words),
            "no {words:?} in: {}",
            self.words
        );
        self
    }
}

const COST_PER_PAGE: &str = "catalogue.cost_per_page:cost_per_page";
const DAYS_SINCE: &str = "catalogue.days_since:days_since";
const PAGE_COUNT: &str = "catalogue.page_count:page_count";
const TEXT_KEY: &str = "catalogue.text_key:text_key";

fn records_again(original: &str) -> String {
    format!(
        "record it again: py-to-rs-factory record {original} --library src --recorded recorded\n"
    )
}

#[test]
fn recording_the_same_tree_twice_gives_one_file_per_function_with_the_same_bytes() {
    let desk = Desk::with_the_fixtures();
    let files = |folder: &str, hash_seed: &str| -> BTreeMap<String, String> {
        let mut command = desk.command("record", &["--recorded", folder]);
        command.env("PYTHONHASHSEED", hash_seed);
        Said::by(command).exits(0);
        std::fs::read_dir(desk.path(folder))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name().into_string().unwrap(),
                    std::fs::read_to_string(entry.path()).unwrap(),
                )
            })
            .collect()
    };
    let first = files("first", "7");
    assert_eq!(first.len(), FUNCTIONS.len());
    for function in &FUNCTIONS {
        assert!(first.contains_key(&format!("catalogue.{0}.{0}", function.name)));
    }
    assert_eq!(first, files("second", "8"));
}

#[test]
fn the_function_that_reads_the_clock_records_no_case_and_is_called_unstable() {
    let desk = Desk::with_the_fixtures();
    desk.record(&[DAYS_SINCE])
        .exits(0)
        .with("unstable: catalogue.days_since:days_since");
    let recording = desk.recording(DAYS_SINCE);
    assert_eq!(recording.cases, []);
    assert!(recording.unstable > 0);
    desk.compare(DAYS_SINCE, "pub fn days_since(_: &str) -> i64 { 0 }")
        .exits(COULD_NOT_RUN)
        .with("catalogue.days_since:days_since is unstable");
}

#[test]
fn every_way_to_read_the_clock_is_unstable() {
    let ways = [
        ("import time", "int(time.time())"),
        ("import time", "time.time_ns()"),
        ("import time", "time.localtime().tm_year"),
        ("import time", "time.strftime('%Y-%m')"),
        ("from datetime import date", "date.today().isoformat()"),
        ("from datetime import datetime", "datetime.now().year"),
        (
            "from datetime import UTC, datetime",
            "datetime.now(UTC).year",
        ),
    ];
    std::thread::scope(|scope| {
        for (import, reads) in ways {
            scope.spawn(move || {
                let desk = Desk::holding(&format!(
                    "{import}\n\ndef asked(given: int):\n    return {reads}\n"
                ));
                desk.record(&["--cases", "3"]).exits(0).with("unstable: ");
                assert_eq!(desk.recording("asked:asked").cases, [], "{reads}");
            });
        }
    });
}

#[test]
fn only_the_inputs_with_two_answers_are_left_out_and_they_are_counted() {
    let desk = Desk::holding(
        "def asked(text: str):\n    return ''.join(set(text)) if len(text) > 8 else text\n",
    );
    desk.record(&[]).exits(0).with(" unstable inputs");
    let recording = desk.recording("asked:asked");
    assert!(recording.unstable > 0);
    assert!(!recording.cases.is_empty());
    desk.compare(
        "asked:asked",
        "pub fn asked(text: &str) -> String { String::from(text) }",
    )
    .with(&format!(
        "{} inputs the original answers differently from run to run",
        recording.unstable
    ));
}

#[test]
fn an_input_that_raises_records_the_type_of_the_exception() {
    let desk = Desk::holding(
        "class TooSmall(ValueError):\n    pass\n\ndef asked(given: int):\n    if given < 0:\n        raise TooSmall(f'{given} is too small')\n    return 1 // given\n",
    );
    desk.record(&[]).exits(0);
    let cases = desk.recording("asked:asked").cases;
    for (input, answer) in [
        ("whole -1", "raises TooSmall"),
        ("whole 0", "raises ZeroDivisionError"),
        ("whole 1", "whole 1"),
    ] {
        let case = cases
            .iter()
            .find(|case| written_input(&case.input) == input)
            .unwrap();
        assert_eq!(case.answer, answer);
    }
}

#[test]
fn a_recording_alone_tells_every_right_port_from_every_wrong_one() {
    let desk = Desk::with_the_fixtures();
    desk.record(&[]).exits(0);
    let desk = &desk;
    std::thread::scope(|scope| {
        for function in &FUNCTIONS {
            let Some(ports) = &function.ports else {
                continue;
            };
            let right = ports.right.iter().map(|port| (port, SAME));
            let wrong = ports.wrong.iter().map(|wrong| (&wrong.port, DIFFERENT));
            for (port, exit_code) in right.chain(wrong) {
                scope.spawn(move || {
                    let original = format!("catalogue.{0}:{0}", function.name);
                    let without_the_library = Desk::empty();
                    without_the_library.write(&file_of(&original), &desk.written(&original));
                    without_the_library
                        .compare(&original, port.code)
                        .exits(exit_code);
                });
            }
        }
    });
}

#[test]
fn a_difference_names_its_line_in_the_recording() {
    let desk = Desk::with_the_fixtures();
    desk.record(&[PAGE_COUNT]).exits(0);
    let said = desk
        .compare(
            PAGE_COUNT,
            "pub fn page_count(_: i64, _: i64) -> &'static str { \"no\" }",
        )
        .exits(DIFFERENT);
    let written = desk.written(PAGE_COUNT);
    let (at, first) = written
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains("\t=> "))
        .unwrap();
    let (input, answer) = first.split_once("\t=> ").unwrap();
    said.with(&format!(
        "on line {} of the recording\n  input:    {input}\n  original: {answer}\n  port:     text \"no\"\n",
        at + 1
    ));
}

#[test]
fn a_recording_without_any_one_of_its_lines_is_refused_with_the_command_that_records_again() {
    let desk = Desk::with_the_fixtures();
    desk.record(&[COST_PER_PAGE, "--cases", "4"]).exits(0);
    let whole = desk.written(COST_PER_PAGE);
    let lines: Vec<&str> = whole.lines().collect();
    for missing in 0..lines.len() {
        let mut rest = lines.clone();
        rest.remove(missing);
        desk.write(&file_of(COST_PER_PAGE), &format!("{}\n", rest.join("\n")));
        desk.compare(COST_PER_PAGE, "")
            .exits(COULD_NOT_RUN)
            .with("cannot be used: ")
            .with(&records_again(COST_PER_PAGE));
    }
}

#[test]
fn a_recording_that_was_changed_or_is_not_there_or_is_of_another_function_is_refused() {
    let desk = Desk::with_the_fixtures();
    desk.record(&[PAGE_COUNT, TEXT_KEY]).exits(0);
    let whole = desk.written(PAGE_COUNT);
    let (header, _) = whole.split_once("cases ").unwrap();
    let refused = [
        (String::new(), "line 1 of its header"),
        (
            whole.replacen("=> whole ", "=> whole 1", 1),
            "its last line does not match",
        ),
        (
            whole.replacen("recording 1", "recording 2", 1),
            "says recording 2",
        ),
        (String::from(header), "should be \"cases ...\""),
        (
            String::from(whole.trim_end()),
            "its last line does not match",
        ),
        (desk.written(TEXT_KEY), "is of catalogue.text_key:text_key"),
    ];
    for (written, why) in refused {
        desk.write(&file_of(PAGE_COUNT), &written);
        desk.compare(PAGE_COUNT, "")
            .exits(COULD_NOT_RUN)
            .with(why)
            .with(&records_again(PAGE_COUNT));
    }
    std::fs::remove_file(desk.path(&file_of(PAGE_COUNT))).unwrap();
    desk.compare(PAGE_COUNT, "")
        .exits(COULD_NOT_RUN)
        .with("No such file")
        .with(&records_again(PAGE_COUNT));
}

const TOOLS: &str = "import math
from .numbers import double as twice
from . import texts

SCALE = 3
BASE = SCALE + 1

def scaled(given: int):
    return given * BASE

def doubled(given: int):
    return twice(given)

def shown(given: int):
    return texts.show(doubled(given))

def floored(given: float):
    return math.floor(given)

def alone(given: int):
    twice = given
    return twice

def late(given: int):
    from .numbers import double
    return double(given)
";
const NUMBERS: &str = "def double(given):\n    return add(given, given)\n\ndef add(one, other):\n    return one + other\n";
const TEXTS: &str = "def show(given):\n    return str(given)\n\ndef hide(given):\n    return ''\n";
const TOOL_NAMES: [&str; 6] = ["scaled", "doubled", "shown", "floored", "alone", "late"];

type Digests = BTreeMap<&'static str, (String, BTreeMap<String, String>)>;

fn digests(tools: &str, numbers: &str, texts: &str) -> Digests {
    let desk = Desk::empty();
    desk.write("src/kit/tools.py", tools);
    desk.write("src/kit/numbers.py", numbers);
    desk.write("src/kit/texts.py", texts);
    let originals = TOOL_NAMES.map(|name| format!("kit.tools:{name}"));
    let mut args: Vec<&str> = originals.iter().map(String::as_str).collect();
    args.extend(["--cases", "3"]);
    desk.record(&args).exits(0);
    TOOL_NAMES
        .into_iter()
        .zip(&originals)
        .map(|(name, original)| {
            let recording = desk.recording(original);
            (name, (recording.source, recording.calls))
        })
        .collect()
}

#[test]
fn the_header_names_each_library_function_called_directly_or_through_another() {
    let digests = digests(TOOLS, NUMBERS, TEXTS);
    let calls = |name: &str| -> Vec<&str> { digests[name].1.keys().map(String::as_str).collect() };
    let none: [&str; 0] = [];
    assert_eq!(calls("scaled"), none);
    assert_eq!(calls("alone"), none);
    for name in ["doubled", "late"] {
        assert_eq!(calls(name), ["kit.numbers:add", "kit.numbers:double"]);
    }
    assert_eq!(
        calls("shown"),
        [
            "kit.numbers:add",
            "kit.numbers:double",
            "kit.texts:show",
            "kit.tools:doubled"
        ]
    );
}

#[track_caller]
fn asked_calls(desk: &Desk, asked: &str, calls: &[&str]) {
    desk.write("src/kit/asked.py", asked);
    desk.write("src/kit/numbers.py", NUMBERS);
    desk.write("src/kit/texts.py", TEXTS);
    desk.record(&["kit.asked:asked", "--cases", "3"]).exits(0);
    let recording = desk.recording("kit.asked:asked");
    let called: Vec<&str> = recording.calls.keys().map(String::as_str).collect();
    assert_eq!(called, calls, "{asked}");
}

#[test]
fn an_import_inside_a_definition_is_followed_however_it_is_written() {
    let numbers = ["kit.numbers:add", "kit.numbers:double"];
    let bodies = [
        "    from . import numbers\n    return numbers.double(given)\n",
        "    from kit import numbers as sums\n    return sums.double(given)\n",
        "    import kit.numbers\n    return kit.numbers.double(given)\n",
        "    import kit.numbers as sums\n    return sums.double(given)\n",
        "    def inner():\n        from .numbers import double\n        return double(given)\n    return inner()\n",
        "    class Held:\n        from .numbers import double\n    return Held.double(given)\n",
        "    global double\n    from .numbers import double\n    return double(given)\n",
    ];
    for body in bodies {
        let asked = format!("def asked(given: int):\n{body}");
        asked_calls(&Desk::empty(), &asked, &numbers);
    }
    asked_calls(
        &Desk::empty(),
        "double = None\n\ndef load():\n    global double\n    from .numbers import double\n\ndef asked(given: int):\n    load()\n    return double(given)\n",
        &["kit.asked:load", "kit.numbers:add", "kit.numbers:double"],
    );
}

#[test]
fn a_package_that_imports_its_own_submodule_is_followed_into_it() {
    let uses = [
        "from . import texts\n\ndef asked(given: int):\n    return texts.show(given)\n",
        "from kit import texts\n\ndef asked(given: int):\n    return texts.show(given)\n",
        "import kit.texts\n\ndef asked(given: int):\n    return kit.texts.show(given)\n",
        "def asked(given: int):\n    from . import texts\n    return texts.show(given)\n",
    ];
    for package in ["from . import texts\n", "from kit import texts\n"] {
        for asked in uses {
            let desk = Desk::empty();
            desk.write("src/kit/__init__.py", package);
            asked_calls(&desk, asked, &["kit.texts:show"]);
        }
    }
}

const ASKED_THROUGH_THE_PACKAGE: [&str; 5] = [
    "from kit import double\n\ndef asked(given: int):\n    return double(given)\n",
    "import kit\n\ndef asked(given: int):\n    return kit.double(given)\n",
    "from kit import *\n\ndef asked(given: int):\n    return double(given)\n",
    "def asked(given: int):\n    from kit import double\n    return double(given)\n",
    "def asked(given: int):\n    import kit\n    return kit.double(given)\n",
];

#[test]
fn a_name_from_a_star_import_is_followed_to_the_module_that_defines_it() {
    let numbers = ["kit.numbers:add", "kit.numbers:double"];
    asked_calls(
        &Desk::empty(),
        "from .numbers import *\n\ndef asked(given: int):\n    return double(given)\n",
        &numbers,
    );
    let packages = [
        "from .numbers import *\n",
        "from .texts import *\nfrom .numbers import *\n",
        "from .between import *\n",
        "try:\n    from .numbers import *\nexcept ImportError:\n    pass\n",
        "double = None\nfrom .numbers import *\n",
    ];
    std::thread::scope(|scope| {
        for package in packages {
            for asked in ASKED_THROUGH_THE_PACKAGE {
                scope.spawn(move || {
                    let desk = Desk::empty();
                    desk.write("src/kit/__init__.py", package);
                    desk.write(
                        "src/kit/between.py",
                        "from .numbers import *\nfrom .between import *\n",
                    );
                    asked_calls(&desk, asked, &numbers);
                });
            }
        }
    });
}

#[test]
fn a_function_named_like_its_module_is_followed_through_a_star_import() {
    for asked in ASKED_THROUGH_THE_PACKAGE {
        let desk = Desk::empty();
        desk.write("src/kit/__init__.py", "from .double import *\n");
        desk.write(
            "src/kit/double.py",
            "from .numbers import add\n\ndef double(given):\n    return add(given, given)\n",
        );
        asked_calls(&desk, asked, &["kit.double:double", "kit.numbers:add"]);
    }
}

#[test]
fn a_module_used_whole_brings_what_it_imports() {
    let asked =
        "import kit\n\ndef asked(given: int):\n    held = kit\n    return held.double(given)\n";
    for (package, calls) in [
        (
            "from .numbers import *\n",
            &["kit", "kit.numbers", "kit.numbers:add"][..],
        ),
        (
            "from .numbers import double\n",
            &["kit", "kit.numbers:add", "kit.numbers:double"],
        ),
    ] {
        let desk = Desk::empty();
        desk.write("src/kit/__init__.py", package);
        asked_calls(&desk, asked, calls);
    }
}

#[test]
fn a_name_no_star_import_in_the_library_brings_takes_the_module_whole() {
    let desk = Desk::empty();
    desk.write("src/kit/__init__.py", "from math import *\n");
    asked_calls(
        &desk,
        "from kit import floor\n\ndef asked(given: int):\n    return floor(given)\n",
        &["kit"],
    );
}

#[test]
fn an_edit_to_which_star_import_brings_a_name_changes_the_digest() {
    let source = |package: &str, other: &str| {
        let desk = Desk::empty();
        desk.write("src/kit/__init__.py", package);
        desk.write("src/kit/other.py", other);
        asked_calls(
            &desk,
            "from kit import double\n\ndef asked(given: int):\n    return double(given)\n",
            &["kit.numbers:add", "kit.numbers:double", "kit.other:double"],
        );
        desk.recording("kit.asked:asked").source
    };
    let package = "from .numbers import *\nfrom .other import *\n";
    let other = "__all__ = ['double']\n\ndef double(given):\n    return given\n";
    let before = source(package, other);
    assert_eq!(before, source(package, other));
    assert_ne!(
        before,
        source("from .other import *\nfrom .numbers import *\n", other)
    );
    assert_ne!(before, source(package, &other.replace("['double']", "[]")));
}

#[test]
fn modules_that_import_one_name_from_each_other_can_be_recorded() {
    let desk = Desk::empty();
    desk.write(
        "src/kit/other.py",
        "try:\n    from .asked import shared\nexcept ImportError:\n    shared = None\n",
    );
    asked_calls(
        &desk,
        "from .other import shared\n\ndef asked(given: int):\n    return shared or given\n",
        &[],
    );
}

#[test]
fn an_edit_changes_the_digests_of_what_it_reaches_and_of_nothing_else() {
    let before = digests(TOOLS, NUMBERS, TEXTS);
    let edits: [(&str, &str, &[&str]); 7] = [
        ("SCALE = 3", "SCALE = 5", &["scaled"]),
        ("twice(given)", "twice(-given)", &["doubled", "shown"]),
        ("double as twice", "double as twice, add", &[]),
        ("one + other", "other + one", &["doubled", "late", "shown"]),
        ("return ''", "return '-'", &[]),
        ("import math", "import cmath as math", &["floored"]),
        (
            "SCALE = 3",
            "SCALE = 3\nmath.floor = int",
            &["alone", "doubled", "floored", "late", "scaled", "shown"],
        ),
    ];
    std::thread::scope(|scope| {
        for (from, to, reached) in edits {
            let before = &before;
            scope.spawn(move || {
                let edited = |source: &str| source.replace(from, to);
                let sources = [TOOLS, NUMBERS, TEXTS].map(edited);
                assert_ne!(sources, [TOOLS, NUMBERS, TEXTS], "{from}");
                let after = digests(&sources[0], &sources[1], &sources[2]);
                let changed: Vec<&str> = after
                    .iter()
                    .filter(|(name, digests)| before[*name] != **digests)
                    .map(|(name, _)| *name)
                    .collect();
                assert_eq!(changed, reached, "{from} became {to}");
            });
        }
    });
}

#[test]
fn what_cannot_be_recorded_is_named_with_the_reason_and_the_rest_is_recorded() {
    let desk = Desk::holding(
        "def bare(given):\n    return given\n\ndef many(given: list[int]):\n    return 1\n\ndef named(*, given: int):\n    return given\n\ndef nothing():\n    return 1\n\ndef lists(given: int):\n    return [given]\n\ndef fine(given: int | None):\n    return given\n\ndef _private(given: int):\n    return given\n",
    );
    let said = desk
        .record(&["--cases", "20"])
        .exits(COULD_NOT_RUN)
        .with("not recorded: asked:bare: its argument given has no type")
        .with("not recorded: asked:many: its argument given is list[int]")
        .with("not recorded: asked:named: its argument given is not given by place")
        .with("not recorded: asked:nothing: it takes no argument")
        .with("not recorded: asked:lists: the original ended without an answer")
        .with("recorded: asked:fine: ");
    assert!(!said.words.contains("_private"), "{}", said.words);
    assert_eq!(std::fs::read_dir(desk.path("recorded")).unwrap().count(), 1);
    assert!(
        desk.written("asked:fine")
            .contains("\nnothing\t=> nothing\n")
    );
    desk.record(&["asked:gone"])
        .exits(COULD_NOT_RUN)
        .with("defines no function gone");
}

#[test]
fn a_python_whose_clock_cannot_be_moved_records_nothing() {
    let desk = Desk::holding("def asked(given: int):\n    return given\n");
    let found = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let python = String::from_utf8(found.stdout).unwrap();
    let bin = desk.path("bin");
    std::fs::create_dir(&bin).unwrap();
    os::write_program(
        bin.join("python3"),
        format!(
            "#!/bin/sh\nunset LD_PRELOAD\nexec {} \"$@\"\n",
            python.trim()
        ),
    )
    .unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let path = std::env::join_paths([bin].into_iter().chain(std::env::split_paths(&path)));
    let mut command = desk.command("record", &["--cases", "2"]);
    command.env("PATH", path.unwrap());
    Said::by(command)
        .exits(COULD_NOT_RUN)
        .with("its clock could not be set");
}

#[test]
fn inputs_that_change_for_a_seed_have_a_new_generator_version() {
    let kinds = ["str", "int", "float", "bool", "str | None"]
        .map(|annotation| Kind::annotated(annotation).unwrap());
    let drawn: String = draw(&kinds, 1, 2000)
        .iter()
        .map(|input| format!("{}\n", written_input(input)))
        .collect();
    let digest = format!("{:x}", Sha256::digest(drawn.as_bytes()));
    assert_eq!(
        (GENERATOR, digest.as_str()),
        (
            1,
            "bba71470888532a89edd4df1b0ea6212d67376262f107ff06f7b1782bdf8c034"
        ),
        "the generator draws other inputs for the same seed: raise GENERATOR in src/draw.rs, then write the new version and digest here"
    );
}
