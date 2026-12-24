#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Output};

use py_to_rs_factory::{
    Bench, FUNCTIONS, GENERATOR, Kind, Recording, draw, write_library, written_input,
};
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
    ];
    for body in bodies {
        let asked = format!("def asked(given: int):\n{body}");
        asked_calls(&Desk::empty(), &asked, &numbers);
    }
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

type Header = (String, BTreeMap<String, String>);

fn header(files: &[(&str, &str)]) -> Header {
    let desk = Desk::empty();
    for (name, contents) in [("numbers.py", NUMBERS), ("texts.py", TEXTS)]
        .iter()
        .chain(files)
    {
        desk.write(&format!("src/kit/{name}"), contents);
    }
    let library = Bench::default().describe(&desk.path("src")).unwrap();
    let asked = library
        .functions
        .into_iter()
        .find(|function| function.original() == "kit.asked:asked")
        .unwrap();
    (asked.source, asked.calls)
}

const STAR: &str = "from .numbers import *\n";
const ASKED_WITH_A_STAR_ON_THE_WAY: [(&str, &str); 9] = [
    (
        STAR,
        "from kit import double\n\ndef asked(given: int):\n    return double(given)\n",
    ),
    (
        STAR,
        "import kit\n\ndef asked(given: int):\n    return kit.double(given)\n",
    ),
    (
        STAR,
        "def asked(given: int):\n    from kit import double\n    return double(given)\n",
    ),
    (
        STAR,
        "from . import numbers\n\ndef asked(given: int):\n    return numbers.double(given)\n",
    ),
    (
        "from .between import *\n",
        "from kit import *\n\ndef asked(given: int):\n    return double(given)\n",
    ),
    (
        "try:\n    from .numbers import *\nexcept ImportError:\n    pass\n",
        "from kit import double\n\ndef asked(given: int):\n    return double(given)\n",
    ),
    (
        "double = None\nfrom .numbers import *\n",
        "from kit import double\n\ndef asked(given: int):\n    return double(given)\n",
    ),
    (
        "from math import *\n",
        "from kit import floor\n\ndef asked(given: int):\n    return floor(given)\n",
    ),
    (
        "",
        "from .between import *\n\ndef asked(given: int):\n    return double(given)\n",
    ),
];

#[test]
fn a_star_import_on_the_way_takes_whole_files_and_works_no_name_out() {
    for (package, asked) in ASKED_WITH_A_STAR_ON_THE_WAY {
        let files = |numbers| {
            header(&[
                ("__init__.py", package),
                (
                    "between.py",
                    "from .numbers import *\nfrom .between import *\n",
                ),
                ("numbers.py", numbers),
                ("asked.py", asked),
            ])
        };
        let (_, before) = files(NUMBERS);
        let (_, after) = files(&format!("{NUMBERS}\nUNUSED = 1\n"));
        assert_ne!(
            before["kit.numbers"], after["kit.numbers"],
            "{package}{asked}"
        );
    }
}

#[test]
fn a_package_with_a_star_import_brings_all_its_submodules_and_what_those_import() {
    let desk = Desk::empty();
    desk.write("src/kit/__init__.py", "from math import *\n");
    desk.write("src/kit/deep/er.py", "import other\n");
    desk.write("src/other.py", "from far.away import thing\n");
    desk.write("src/far/away.py", "thing = 1\n");
    desk.write("src/unrelated.py", "thing = 1\n");
    asked_calls(
        &desk,
        "from kit import floor\n\ndef asked(given: int):\n    return floor(given)\n",
        &[
            "far.away",
            "kit",
            "kit.asked",
            "kit.deep",
            "kit.deep.er",
            "kit.numbers",
            "kit.texts",
            "other",
        ],
    );
}

#[test]
fn a_submodule_that_binds_its_own_name_is_not_hidden_by_a_star_import_of_it() {
    let submodules = [
        ("_cache", "_cache = {}\n"),
        (
            "slug",
            "__all__ = ['other']\n\ndef slug(given):\n    return given\n",
        ),
    ];
    for (name, binds) in submodules {
        for asked in [
            format!(
                "from . import {name}\n\ndef asked(given: int):\n    return {name}.cached(given)\n"
            ),
            format!("import kit\n\ndef asked(given: int):\n    return kit.{name}.cached(given)\n"),
        ] {
            let with = |cached: &str| {
                header(&[
                    ("__init__.py", &format!("from .{name} import *\n")),
                    (
                        &format!("{name}.py"),
                        &format!("{binds}\ndef cached(given):\n    return {cached}\n"),
                    ),
                    ("asked.py", &asked),
                ])
            };
            assert_ne!(with("given + 1"), with("given + 2"), "{asked}");
        }
    }
}

#[test]
fn an_edit_to_a_called_function_changes_the_header_when_the_call_is_not_plainly_one_function() {
    let calls = "\ndef asked(given: int):\n    return double(given)\n";
    let layouts = [
        (
            "",
            String::from(
                "import kit.numbers\n\ndef asked(given: int):\n    held = kit\n    return held.numbers.double(given)\n",
            ),
        ),
        (
            "",
            String::from(
                "from . import numbers\n\ndef asked(given: int):\n    return getattr(numbers, 'double')(given)\n",
            ),
        ),
        (
            "",
            String::from(
                "import importlib\n\ndef asked(given: int):\n    return importlib.import_module('kit.numbers').double(given)\n",
            ),
        ),
        (
            "",
            String::from(
                "import sys\nimport kit.numbers\n\ndef asked(given: int):\n    return sys.modules['kit.numbers'].double(given)\n",
            ),
        ),
        (
            "",
            format!(
                "try:\n    from .missing import double\nexcept ImportError:\n    from .numbers import double\n{calls}"
            ),
        ),
        (
            "",
            format!("from . import numbers\nif numbers:\n    double = numbers.double\n{calls}"),
        ),
        (
            "",
            format!("from .numbers import double as other\nheld = (double := other)\n{calls}"),
        ),
        (
            "",
            String::from(
                "numbers = None\n\ndef load():\n    global numbers\n    from . import numbers\n    numbers.add(1, 1)\n\ndef asked(given: int):\n    load()\n    return numbers.double(given)\n",
            ),
        ),
        (
            "",
            format!(
                "from . import numbers\ndouble = None\n\ndef load():\n    global double\n    double = numbers.double\n\nREADY = load()\n{calls}"
            ),
        ),
        (
            "",
            String::from(
                "KNOWN = {}\n\ndef known(function):\n    KNOWN[function.__name__] = function\n    return function\n\n@known\ndef twice(given):\n    from .numbers import double\n    return double(given)\n\ndef asked(given: int):\n    return KNOWN['twice'](given)\n",
            ),
        ),
        (
            "",
            String::from(
                "KNOWN = []\n\nclass Base:\n    def __init_subclass__(cls):\n        KNOWN.append(cls)\n\nclass Twice(Base):\n    from .numbers import double\n\ndef asked(given: int):\n    return KNOWN[0].double(given)\n",
            ),
        ),
        (
            "",
            String::from(
                "from .numbers import double\n\nclass Held:\n    double = double\n\ndef asked(given: int):\n    return Held.double(given)\n",
            ),
        ),
        (
            "",
            String::from(
                "from .numbers import double as _Held__double\n\nclass Held:\n    def go(self, given):\n        return __double(given)\n\ndef asked(given: int):\n    return Held().go(given)\n",
            ),
        ),
        (
            "",
            String::from(
                "from . import patch, texts\n\ndef asked(given: int):\n    return texts.show(given)\n",
            ),
        ),
        (
            "def __getattr__(name):\n    from . import numbers\n    return getattr(numbers, name)\n",
            format!("from kit import double\n{calls}"),
        ),
        (
            "from . import numbers as texts\n",
            String::from(
                "import kit.texts as held\n\ndef asked(given: int):\n    return held.double(given)\n",
            ),
        ),
        (
            "",
            String::from(
                "from .numbers import double\n\nNAMES = vars()\n\ndef asked(given: int):\n    return NAMES['double'](given)\n",
            ),
        ),
        (
            "",
            String::from(
                "from .numbers import double\n\nNAMES = locals()\n\ndef asked(given: int):\n    return NAMES['double'](given)\n",
            ),
        ),
        (
            "",
            String::from(
                "from .numbers import double\n\ndef asked(given: int):\n    return asked.__globals__['double'](given)\n",
            ),
        ),
        (
            "",
            String::from(
                "import sys\nfrom .numbers import double\n\ndef asked(given: int):\n    return sys._getframe().f_globals['double'](given)\n",
            ),
        ),
        (
            "",
            String::from(
                "import sys\nfrom .numbers import double\n\nNAMES = sys._getframe().f_locals\n\ndef asked(given: int):\n    return NAMES['double'](given)\n",
            ),
        ),
        (
            "",
            String::from(
                "import inspect\nfrom .numbers import double\n\ndef asked(given: int):\n    return getattr(inspect.getmodule(asked), 'double')(given)\n",
            ),
        ),
        (
            "",
            String::from(
                "import builtins\nfrom .numbers import double\n\ndef asked(given: int):\n    return getattr(builtins, 'eval')('double')(given)\n",
            ),
        ),
        (
            "",
            String::from(
                "numbers = __lazy_import__('kit.numbers', fromlist=('double',))\n\ndef asked(given: int):\n    return numbers.double(given)\n",
            ),
        ),
    ];
    for (package, asked) in &layouts {
        let with = |numbers: &str| {
            header(&[
                ("__init__.py", package),
                (
                    "patch.py",
                    "from . import numbers, texts\n\ntexts.show = numbers.double\n",
                ),
                ("numbers.py", numbers),
                ("asked.py", asked),
            ])
        };
        let edited = NUMBERS.replace("one + other", "other + one");
        assert_eq!(with(NUMBERS), with(NUMBERS), "{asked}");
        assert_ne!(with(NUMBERS), with(&edited), "{package}{asked}");
    }
}

#[test]
fn the_order_of_what_a_module_does_when_it_is_loaded_changes_the_header() {
    let with = |first: &str, second: &str| {
        header(&[(
            "asked.py",
            &format!(
                "from . import texts\n\ntexts.show = {first}\ntexts.show = {second}\n\ndef asked(given: int):\n    return texts.show(given)\n"
            ),
        )])
    };
    assert_ne!(with("int", "str"), with("str", "int"));
    let first_of_known = |after: &str, before: &str| {
        header(&[(
            "asked.py",
            &format!("KNOWN = [1]\n{before}{after}\ndef asked(given: int):\n    return FIRST\n"),
        )])
    };
    let (reads, writes) = ("FIRST = KNOWN[0]\n", "KNOWN[0] = 2\n");
    assert_ne!(first_of_known(reads, writes), first_of_known(writes, reads));
}

#[test]
fn swapping_what_two_names_stand_for_changes_the_header() {
    let gap = "\ndef gap(given: int):\n    return first(given) - second(given)\n";
    let asks_gap =
        "from .tools import gap\n\ndef asked(given: int):\n    return gap(given)\n".to_owned();
    let asks_itself = "\ndef asked(given: int):\n    return first(given) - second(given)\n";
    let asks_modules = "\ndef asked(given: int):\n    return a.show(given) + b.show(given)\n";
    let asks_the_package =
        "from kit import first, second\n\ndef asked(given: int):\n    return first(given) - second(given)\n"
            .to_owned();
    let names = "from .numbers import double as first, half as second\n";
    let names_swapped = "from .numbers import half as first, double as second\n";
    let modules = "from . import one as a, two as b\n";
    let modules_swapped = "from . import two as a, one as b\n";
    let numbers =
        "def double(given):\n    return given * 2\n\ndef half(given):\n    return given / 2\n";
    let with = |package: &str, tools: &str, asked: &str| {
        header(&[
            ("__init__.py", package),
            ("numbers.py", numbers),
            ("one.py", "def show(given):\n    return 'one'\n"),
            ("two.py", "def show(given):\n    return 'two'\n"),
            ("tools.py", tools),
            ("asked.py", asked),
        ])
    };
    assert_ne!(
        with("", &format!("{names}{gap}"), &asks_gap),
        with("", &format!("{names_swapped}{gap}"), &asks_gap),
        "in the file of a called function"
    );
    assert_ne!(
        with("", "", &format!("{names}{asks_itself}")),
        with("", "", &format!("{names_swapped}{asks_itself}")),
        "in the file of the recorded function"
    );
    assert_ne!(
        with("", "", &format!("{modules}{asks_modules}")),
        with("", "", &format!("{modules_swapped}{asks_modules}")),
        "between two modules"
    );
    assert_ne!(
        with(names, "", &asks_the_package),
        with(names_swapped, "", &asks_the_package),
        "in the package on the way"
    );
}

#[test]
fn swapping_the_constants_of_two_modules_changes_the_header() {
    let with = |one: &str, two: &str| {
        header(&[
            ("one.py", one),
            ("two.py", two),
            (
                "asked.py",
                "from . import one, two\n\ndef asked(given: int):\n    return given * one.RATE - two.RATE\n",
            ),
        ])
    };
    assert_ne!(
        with("RATE = 3\n", "RATE = 5\n"),
        with("RATE = 5\n", "RATE = 3\n")
    );
}

#[test]
fn the_order_in_which_a_module_imports_changes_the_header() {
    let asks = "\ndef asked(given: int):\n    return texts.show(given)\n";
    let asks_shown = "\ndef asked(given: int):\n    return SHOWN(given)\n";
    let orders = [
        (
            format!("from . import texts\nfrom . import patch_a\nfrom . import patch_b\n{asks}"),
            format!("from . import texts\nfrom . import patch_b\nfrom . import patch_a\n{asks}"),
        ),
        (
            format!(
                "from . import texts\n\nclass A:\n    from . import patch_a\n\nclass B:\n    from . import patch_b\n{asks}"
            ),
            format!(
                "from . import texts\n\nclass B:\n    from . import patch_b\n\nclass A:\n    from . import patch_a\n{asks}"
            ),
        ),
        (
            format!("from . import texts\nSHOWN = texts.show\nfrom . import patch_a\n{asks_shown}"),
            format!("from . import texts\nfrom . import patch_a\nSHOWN = texts.show\n{asks_shown}"),
        ),
    ];
    for (before, after) in &orders {
        let with = |asked: &str| {
            header(&[
                (
                    "patch_a.py",
                    "from . import texts\n\ntexts.show = texts.hide\n",
                ),
                ("patch_b.py", "from . import texts\n\ntexts.show = str\n"),
                ("asked.py", asked),
            ])
        };
        assert_ne!(with(before), with(after), "{before}");
    }
}

#[test]
fn naming_an_import_as_lazy_changes_the_header() {
    let with = |lazy: &str| {
        header(&[
            (
                "patch.py",
                "from . import texts\n\ntexts.show = texts.hide\n",
            ),
            (
                "asked.py",
                &format!(
                    "__lazy_modules__ = [{lazy}]\nimport kit.texts\nimport kit.patch\n\ndef asked(given: int):\n    return kit.texts.show(given)\n"
                ),
            ),
        ])
    };
    assert_ne!(with(""), with("'kit.patch'"));
}

#[test]
fn an_edit_to_what_a_function_reads_of_its_whole_module_changes_the_header() {
    let edits = [
        ("Usage: one", "Usage: two"),
        ("RATE: int", "RATE: str"),
        ("return 1", "return 2"),
    ];
    let reads = [
        ("", "__doc__", &edits[..1]),
        ("__doc__ = __doc__.strip()\n", "__doc__", &edits[..1]),
        ("USAGE = __doc__\n", "USAGE", &edits[..1]),
        ("", "__annotations__", &edits[1..2]),
        ("", "__annotate__(1)", &edits[1..2]),
        ("", "__loader__.get_source(__name__)", &edits[..]),
        ("", "__spec__.loader.get_source(__name__)", &edits[..]),
    ];
    let asks_texts =
        "from . import texts\n\ndef asked(given: int):\n    return texts.show(given)\n";
    for (sets, read, edits) in reads {
        let file = |function: &str| {
            format!(
                "\"\"\"Usage: one\"\"\"\n{sets}RATE: int = 3\n\ndef unused():\n    return 1\n\ndef {function}:\n    return {read}\n"
            )
        };
        let called = |texts: &str| header(&[("texts.py", texts), ("asked.py", asks_texts)]);
        let recorded = |asked: &str| header(&[("asked.py", asked)]);
        let texts = file("show(given)");
        let asked = file("asked(given: int)");
        for (from, to) in edits {
            assert_ne!(
                called(&texts),
                called(&texts.replace(from, to)),
                "{sets}{read} in the file of a called function: {from} became {to}"
            );
            assert_ne!(
                recorded(&asked),
                recorded(&asked.replace(from, to)),
                "{sets}{read} in the file of the recorded function: {from} became {to}"
            );
        }
    }
}

#[test]
fn a_package_is_digested_and_not_the_module_that_shares_its_name() {
    let asked = "from .numbers import double\n\ndef asked(given: int):\n    return double(given)\n";
    let with = |package: &str, module: &str| {
        header(&[
            ("numbers/__init__.py", package),
            ("numbers.py", module),
            ("asked.py", asked),
        ])
    };
    let edited = NUMBERS.replace("one + other", "other + one");
    let before = with(NUMBERS, NUMBERS);
    assert_ne!(before, with(&edited, NUMBERS));
    assert_eq!(before, with(NUMBERS, &edited));
}

#[test]
fn a_package_that_is_imported_more_than_once_is_still_followed_to_the_single_function() {
    asked_calls(
        &Desk::empty(),
        "import kit.numbers\nimport kit.texts\nimport kit.numbers as sums\n\nCOUNT: int = 3\n\ndef asked(given: int):\n    return kit.texts.show(given) + str(sums.add(given, COUNT)) + __name__\n",
        &["kit.numbers:add", "kit.texts:show"],
    );
}

#[test]
fn modules_that_import_one_name_from_each_other_can_be_recorded() {
    let (_, calls) = header(&[
        ("other.py", "from .asked import shared\n"),
        (
            "asked.py",
            "from .other import shared\n\ndef asked(given: int):\n    return shared or given\n",
        ),
    ]);
    assert_eq!(calls, BTreeMap::new());
    asked_calls(
        &Desk::empty(),
        "try:\n    from .asked import shared\nexcept ImportError:\n    shared = None\n\ndef asked(given: int):\n    return shared or given\n",
        &["kit.asked"],
    );
}

#[test]
fn an_edit_changes_the_digests_of_what_it_reaches_and_an_edited_import_changes_all_of_them() {
    let before = digests(TOOLS, NUMBERS, TEXTS);
    let all = ["alone", "doubled", "floored", "late", "scaled", "shown"];
    let edits: [(&str, &str, &[&str]); 7] = [
        ("SCALE = 3", "SCALE = 5", &["scaled"]),
        ("twice(given)", "twice(-given)", &["doubled", "shown"]),
        ("double as twice", "double as twice, add", &all),
        ("one + other", "other + one", &["doubled", "late", "shown"]),
        ("return ''", "return '-'", &[]),
        ("import math", "import cmath as math", &all),
        ("SCALE = 3", "SCALE = 3\nmath.floor = int", &all),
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
