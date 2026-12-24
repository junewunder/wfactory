#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../fixtures/mod.rs"]
mod fixtures;

use fixtures::catalogue::FUNCTIONS;
use fixtures::{Port, Ports, write_library};
use std::collections::BTreeMap;
use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::LazyLock;

use py_to_rs_factory::{
    AskedTwice, Bench, Case, Described, Exchanged, GENERATOR, Kind, Original, Recording, draw,
    written_input,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use test_services::command_in_world;

#[allow(dead_code)]
#[path = "../drivers/driver.rs"]
mod driver;
#[allow(dead_code)]
#[path = "../src/exchange.rs"]
mod exchange;

type Asked = fn(&[exchange::Exchanged]) -> Result<String, String>;

macro_rules! compiled_into_this_test {
    ($($module:ident: $function:ident($($at:literal)*) in $file:literal;)*) => {
        $(
            #[allow(clippy::all)]
            #[path = $file]
            mod $module;
        )*

        const COMPILED: &[(&str, Asked)] = &[$(
            (include_str!($file), |given| {
                Ok(driver::Answer::said(&$module::$function($(driver::taken(&given[$at])?),*)))
            }),
        )*];
    };
}

compiled_into_this_test! {
    cost_right: cost_per_page(0 1 2) in "../fixtures/catalogue/ports/cost_per_page/right.rs";
    cost_free: cost_per_page(0 1 2) in "../fixtures/catalogue/ports/cost_per_page/free_without_pages.rs";
    cost_half_up: cost_per_page(0 1 2) in "../fixtures/catalogue/ports/cost_per_page/rounds_half_up.rs";
    duration_right: duration_seconds(0) in "../fixtures/catalogue/ports/duration_seconds/right.rs";
    duration_sign: duration_seconds(0) in "../fixtures/catalogue/ports/duration_seconds/takes_a_sign.rs";
    duration_trims: duration_seconds(0) in "../fixtures/catalogue/ports/duration_seconds/trims_only_white_space.rs";
    count_right: page_count(0 1) in "../fixtures/catalogue/ports/page_count/right.rs";
    count_toward_zero: page_count(0 1) in "../fixtures/catalogue/ports/page_count/divides_toward_zero.rs";
    count_none_fit: page_count(0 1) in "../fixtures/catalogue/ports/page_count/no_pages_when_none_fit.rs";
    price_right: price_each(0 1) in "../fixtures/catalogue/ports/price_each/right.rs";
    price_half_up: price_each(0 1) in "../fixtures/catalogue/ports/price_each/rounds_half_up.rs";
    price_scales: price_each(0 1) in "../fixtures/catalogue/ports/price_each/scales_before_rounding.rs";
    key_right: text_key(0) in "../fixtures/catalogue/ports/text_key/right.rs";
    key_vowel_signs: text_key(0) in "../fixtures/catalogue/ports/text_key/keeps_vowel_signs.rs";
    key_each_letter: text_key(0) in "../fixtures/catalogue/ports/text_key/lowers_each_letter_alone.rs";
}

fn first_difference<'a>(port: &Port, cases: &'a [Case]) -> Option<&'a Case> {
    let (_, ask) = COMPILED
        .iter()
        .find(|(code, _)| *code == port.code)
        .unwrap_or_else(|| {
            panic!(
                "add the file of the port {:?} to compiled_into_this_test",
                port.name
            )
        });
    cases.iter().find(|case| {
        let input = exchange::read_input(&written_input(&case.input)).unwrap();
        let answer = catch_unwind(|| ask(&input).unwrap_or_else(|cannot| cannot));
        answer.ok().as_ref() != Some(&case.answer)
    })
}

static BUILDS_EACH_CLOCK_ONCE: LazyLock<PathBuf> = LazyLock::new(|| {
    let said = |asked: &str| {
        let ran = Command::new("rustc")
            .args(asked.split(' '))
            .output()
            .unwrap();
        String::from_utf8(ran.stdout).unwrap()
    };
    let version = Sha256::digest(said("--version --verbose"));
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("clocks-{version:x}"));
    std::fs::create_dir_all(&folder).unwrap();
    let rustc = Path::new(said("--print sysroot").trim()).join("bin/rustc");
    let script = format!(
        r#"#!/bin/sh
case "$*" in *"--crate-type cdylib"*)
    built="{}/$({{ printf '%s\n' "$@"; cat clock.rs; }} | sha256sum | cut -c 1-64)"
    [ -e "$built" ] || {{ "{1}" "$@" && cp clock "$built.$$" && mv "$built.$$" "$built"; }} || exit
    exec cp "$built" clock ;;
esac
exec "{1}" "$@"
"#,
        folder.display(),
        rustc.display()
    );
    let written = folder.join(format!("rustc.{}", std::process::id()));
    os::write_program(&written, script).unwrap();
    std::fs::rename(written, folder.join("rustc")).unwrap();
    folder
});

fn bench() -> Bench {
    Bench {
        rustc: BUILDS_EACH_CLOCK_ONCE.join("rustc"),
        ..Bench::default()
    }
}

fn path_beginning_with(folder: &Path) -> std::ffi::OsString {
    let path = std::env::var_os("PATH").unwrap();
    let folders = [folder.to_path_buf()]
        .into_iter()
        .chain(std::env::split_paths(&path));
    std::env::join_paths(folders).unwrap()
}

struct Recorded {
    said: String,
    files: BTreeMap<String, String>,
}

impl Recorded {
    fn by(desk: &Desk, folder: &str, hash_seed: &str) -> Recorded {
        let mut command = desk.command("record", &["--recorded", folder]);
        command.env("PYTHONHASHSEED", hash_seed);
        let said = Said::by(command).exits(0).words;
        let files = std::fs::read_dir(desk.path(folder))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name().into_string().unwrap(),
                    std::fs::read_to_string(entry.path()).unwrap(),
                )
            })
            .collect();
        Recorded { said, files }
    }

    fn beside(&self, desk: Desk) -> Desk {
        for (name, written) in &self.files {
            desk.write(&format!("recorded/{name}"), written);
        }
        desk
    }
}

static FIXTURES_RECORDED: LazyLock<Recorded> =
    LazyLock::new(|| Recorded::by(&Desk::with_the_fixtures(), "recorded", "7"));
static ADDS_ONE_RECORDED: LazyLock<Recorded> =
    LazyLock::new(|| Recorded::by(&Desk::holding(ADDS_ONE), "recorded", "7"));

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

    fn with_the_fixtures_recorded() -> Desk {
        FIXTURES_RECORDED.beside(Desk::with_the_fixtures())
    }

    fn holding_what_adds_one_recorded() -> Desk {
        ADDS_ONE_RECORDED.beside(Desk::holding(ADDS_ONE))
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
        let mut command = command_in_world(FACTORY, self.dir.path());
        command
            .arg(name)
            .args(args)
            .args(["--library", "src"])
            .current_dir(self.dir.path())
            .env("PATH", path_beginning_with(&BUILDS_EACH_CLOCK_ONCE))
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
        self.compare_with(original, &["--port", "port.rs"])
    }

    fn compare_with(&self, original: &str, more: &[&str]) -> Said {
        let recording = [original, "--recording", &file_of(original)];
        Said::by(self.command("compare", &[&recording[..], more].concat()))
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
    let first = &FIXTURES_RECORDED.files;
    assert_eq!(first.len(), FUNCTIONS.len());
    for function in &FUNCTIONS {
        assert!(first.contains_key(&format!("catalogue.{0}.{0}", function.name)));
    }
    let second = Recorded::by(&Desk::with_the_fixtures(), "second", "8");
    assert_eq!(*first, second.files);
}

#[test]
fn the_function_that_reads_the_clock_records_no_case_and_is_called_unstable() {
    let desk = Desk::with_the_fixtures_recorded();
    let said = &FIXTURES_RECORDED.said;
    assert!(
        said.contains("unstable: catalogue.days_since:days_since"),
        "{said}"
    );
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
        "int(time.time())",
        "time.time_ns()",
        "time.localtime().tm_year",
        "time.strftime('%Y-%m')",
        "date.today().isoformat()",
        "datetime.now().year",
        "datetime.now(UTC).year",
    ];
    let listed: String = ways.map(|way| format!("    lambda: {way},\n")).concat();
    let desk = Desk::holding(&format!(
        "import time\nfrom datetime import UTC, date, datetime\n\nWAYS = [\n{listed}    lambda: 'the same',\n]\n\ndef asked(way: int):\n    return WAYS[way]()\n"
    ));
    let original = Original {
        library: &desk.path("src"),
        module: "asked",
        function: "asked",
    };
    let every_way: Vec<_> = (0..=ways.len())
        .map(|way| vec![Exchanged::Whole(way.to_string())])
        .collect();
    let AskedTwice { cases, unstable } = bench().ask_twice(&original, &every_way).unwrap();
    let stable: Vec<_> = cases.into_iter().map(|case| case.input).collect();
    assert_eq!(stable, every_way[ways.len()..]);
    assert_eq!(unstable, ways.len());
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
    .exits(SAME)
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

fn ported() -> impl Iterator<Item = (&'static str, &'static Ports)> {
    const { &FUNCTIONS }
        .iter()
        .filter_map(|function| Some((function.name, function.ports.as_ref()?)))
}

#[test]
fn the_recorded_inputs_tell_every_right_port_from_every_wrong_one() {
    let desk = Desk::with_the_fixtures_recorded();
    for (name, ports) in ported() {
        let cases = desk.recording(&format!("catalogue.{name}:{name}")).cases;
        for right in ports.right {
            assert_eq!(first_difference(right, &cases), None, "{name}");
        }
        for wrong in ports.wrong {
            let found = first_difference(&wrong.port, &cases);
            assert!(found.is_some(), "{name} {}", wrong.port.name);
        }
    }
}

const ADDS_ONE: &str = "def asked(given: int):\n    return given + 1\n";
const ADDS_ONE_UP_TO_TEN: &str =
    "def asked(given: int):\n    return given + 1 if given <= 10 else given\n";

impl Desk {
    fn no_verdict(&self) -> Value {
        let said = self
            .compare_with("asked:asked", &["--port", "port.rs", "--json"])
            .exits(COULD_NOT_RUN);
        serde_json::from_str(&said.words).unwrap()
    }

    fn ask_with_no_port(&self) -> Said {
        self.compare_with("asked:asked", &[])
    }
}

#[test]
fn an_original_edited_after_it_was_recorded_gives_no_port_a_verdict_and_lists_only_what_changed() {
    let desk = Desk::holding_what_adds_one_recorded();
    desk.ask_with_no_port()
        .exits(0)
        .with("as recorded: asked:asked answers all ");
    desk.write("src/asked.py", ADDS_ONE_UP_TO_TEN);
    let recording = desk.recording("asked:asked");
    let above_ten: Vec<Value> = recording
        .cases
        .iter()
        .enumerate()
        .filter_map(|(at, case)| {
            let [Exchanged::Whole(digits)] = &case.input[..] else {
                panic!("{case:?}");
            };
            let above_ten = !digits.starts_with('-')
                && (digits.len() > 2 || digits.parse::<i64>().unwrap() > 10);
            above_ten.then(|| {
                json!({
                    "line": recording.lines_before_the_cases() + at + 1,
                    "input": written_input(&case.input),
                    "recorded": case.answer,
                    "now": [written_input(&case.input)],
                })
            })
        })
        .collect();
    assert!((1..recording.cases.len()).contains(&above_ten.len()));
    desk.ask_with_no_port()
        .exits(COULD_NOT_RUN)
        .with("the original asked:asked changed after it was recorded")
        .with(&format!(
            "{} of the {} recorded",
            above_ten.len(),
            recording.cases.len()
        ))
        .with(&records_again("asked:asked"));
    for port in [
        "pub fn asked(given: i128) -> i128 { given + 1 }",
        "pub fn asked(given: i128) -> i128 { if given <= 10 { given + 1 } else { given } }",
        "pub fn asked(_: i128) -> i128 { 0 }",
        "this does not compile",
    ] {
        desk.write("port.rs", port);
        let said = desk.no_verdict();
        assert_eq!(said["verdict"], "original_changed");
        assert_eq!(said["inputs"], Value::Array(above_ten.clone()), "{port}");
    }
    desk.record(&[]).exits(0);
    desk.ask_with_no_port().exits(0);
}

#[test]
fn an_original_that_varies_from_run_to_run_is_called_unstable_and_never_changed() {
    let new_twice_then_newer = "from pathlib import Path\n\nRUNS = Path(__file__).with_name('runs')\nRUN = int(RUNS.read_text()) if RUNS.exists() else 0\nRUNS.write_text(str(RUN + 1))\n\ndef asked(given: int):\n    return RUN // 2\n";
    let reads_the_clock = "import time\n\ndef asked(given: int):\n    return time.time_ns() if given > 10 else given + 1\n";
    let differs_only_later = "import time\n\nLOADED = time.time() > __import__('os').stat(__file__).st_mtime + 86400\n\ndef asked(given: int):\n    return given if LOADED else given + 1\n";
    let hashes = "def asked(given: int):\n    return hash('a')\n";
    let changed_for_some = "import time\n\ndef asked(given: int):\n    return time.time_ns() if given > 10 else given\n";
    let new_from_the_start = Desk::holding(new_twice_then_newer);
    new_from_the_start.record(&["--cases", "40"]).exits(0);
    let desk = Desk::holding_what_adds_one_recorded();
    for (desk, after) in [
        (&new_from_the_start, new_twice_then_newer),
        (&desk, reads_the_clock),
        (&desk, differs_only_later),
        (&desk, hashes),
    ] {
        desk.write("src/asked.py", after);
        let said = desk
            .compare(
                "asked:asked",
                "pub fn asked(given: i128) -> i128 { given + 1 }",
            )
            .exits(COULD_NOT_RUN)
            .with("the original asked:asked is unstable");
        assert!(!said.words.contains("changed"), "{after}: {}", said.words);
    }
    desk.write("src/asked.py", changed_for_some);
    desk.write("port.rs", "pub fn asked(given: i128) -> i128 { given + 1 }");
    let said = desk.no_verdict();
    assert_eq!(said["verdict"], "original_unstable");
    let inputs = said["inputs"].as_array().unwrap();
    assert!(!inputs.is_empty());
    for input in inputs {
        assert!(input["now"].as_array().unwrap().len() > 1, "{input}");
        assert!(!input["input"].as_str().unwrap().contains('-'), "{input}");
    }
}

#[test]
fn an_original_that_can_no_longer_be_asked_could_not_run() {
    let desk = Desk::holding_what_adds_one_recorded();
    desk.write("src/asked.py", "asks = 1\n");
    desk.compare(
        "asked:asked",
        "pub fn asked(given: i128) -> i128 { given + 1 }",
    )
    .exits(COULD_NOT_RUN)
    .with("the original asked:asked was not loaded");
}

#[test]
fn a_written_port_that_differs_names_the_line_in_the_recording() {
    let desk = Desk::with_the_fixtures_recorded();
    desk.write(
        "wrong.rs",
        "pub fn page_count(_: i64, _: i64) -> &'static str { \"no\" }",
    );
    let said = desk
        .compare_with(PAGE_COUNT, &["--port", "wrong.rs", "--if-written"])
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
fn a_port_that_is_not_written_differs_unless_only_a_written_one_is_asked_for() {
    let desk = Desk::with_the_fixtures_recorded();
    let none = ["--port", "none.rs", "--if-written"];
    desk.compare_with(PAGE_COUNT, &none[..2]).exits(DIFFERENT);
    desk.compare_with(PAGE_COUNT, &none)
        .exits(SAME)
        .with("no port is written at none.rs");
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
    let desk = Desk::with_the_fixtures_recorded();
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

const NUMBERS: &str = "def double(given):\n    return given * 2\n";
const TEXTS: &str =
    "from .numbers import double\n\ndef show(given):\n    return str(double(given))\n";
const ASKS_TEXTS: &str =
    "from . import texts\n\ndef asked(given: int):\n    return texts.show(given)\n";

fn asked_in(files: &[(&str, &str)]) -> Described {
    asked_in_linked(files, &[])
}

fn asked_in_linked(files: &[(&str, &str)], links: &[(&str, &str)]) -> Described {
    let desk = Desk::empty();
    for (path, contents) in files {
        desk.write(&format!("src/{path}"), contents);
    }
    for (link, target) in links {
        std::os::unix::fs::symlink(target, desk.path(&format!("src/{link}"))).unwrap();
    }
    the_function(&described_in(&desk), "kit.asked:asked").clone()
}

fn described_in(desk: &Desk) -> Vec<Described> {
    bench().describe(&desk.path("src")).unwrap().functions
}

fn the_function<'a>(functions: &'a [Described], original: &str) -> &'a Described {
    functions
        .iter()
        .find(|function| function.original() == original)
        .unwrap_or_else(|| panic!("{original} is not in {functions:?}"))
}

fn files_named(files: &[(&str, &str)]) -> Vec<String> {
    asked_in(files).files.into_keys().collect()
}

#[test]
fn the_header_has_a_line_for_each_file_the_functions_file_imports_and_each_those_import() {
    let desk = Desk::empty();
    let reached = [
        ("kit/__init__.py", "\"\"\"A kit.\"\"\"\n"),
        ("kit/asked.py", ASKS_TEXTS),
        ("kit/numbers.py", NUMBERS),
        ("kit/texts.py", TEXTS),
    ];
    for (path, contents) in reached.iter().chain(&[("kit/unrelated.py", "RATE = 3\n")]) {
        desk.write(&format!("src/{path}"), contents);
    }
    desk.record(&["kit.asked:asked", "--cases", "3"]).exits(0);
    let lines: String = reached
        .iter()
        .map(|(path, contents)| format!("file {path} sha256:{:x}\n", Sha256::digest(contents)))
        .collect();
    let written = desk.written("kit.asked:asked");
    assert!(written.contains(&format!("\n{lines}python ")), "{written}");
}

#[test]
fn an_import_counts_wherever_it_is_and_however_it_is_written() {
    let imports = [
        "from . import numbers\n",
        "from .numbers import double as twice\n",
        "from kit import numbers as sums\n",
        "from kit.numbers import *\n",
        "import kit.numbers\n",
        "import math, kit.numbers as sums\n",
        "from .. import kit\nfrom ..kit import numbers\n",
        "try:\n    from .missing import double\nexcept ImportError:\n    from .numbers import double\n",
        "def late():\n    from .numbers import double\n",
        "class Held:\n    def late(self):\n        import kit.numbers\n",
    ];
    let desk = Desk::empty();
    for (at, import) in imports.iter().enumerate() {
        let kit = format!("case_{at}");
        for (file, contents) in [
            ("__init__.py", ""),
            ("numbers.py", NUMBERS),
            ("unrelated.py", ""),
            (
                "asked.py",
                &format!(
                    "{}\ndef asked(given: int):\n    return given\n",
                    import.replace("kit", &kit)
                ),
            ),
        ] {
            desk.write(&format!("src/{kit}/{file}"), contents);
        }
    }
    let functions = described_in(&desk);
    for (at, import) in imports.iter().enumerate() {
        let files = &the_function(&functions, &format!("case_{at}.asked:asked")).files;
        let reached = ["__init__.py", "asked.py", "numbers.py"];
        assert!(
            files
                .keys()
                .eq(&reached.map(|file| format!("case_{at}/{file}"))),
            "{import}: {files:?}"
        );
    }
}

#[test]
fn importing_a_module_counts_every_package_above_it_and_what_those_import() {
    assert_eq!(
        files_named(&[
            (
                "kit/asked.py",
                "import far.deep.away\n\ndef asked(given: int):\n    return given\n",
            ),
            ("far/__init__.py", "from .side import RATE\n"),
            ("far/side.py", "RATE = 3\n"),
            ("far/deep/__init__.py", "from ..other import RATE\n"),
            ("far/other.py", "RATE = 3\n"),
            ("far/deep/away.py", ""),
            ("far/deep/unrelated.py", ""),
        ]),
        [
            "far/__init__.py",
            "far/deep/__init__.py",
            "far/deep/away.py",
            "far/other.py",
            "far/side.py",
            "kit/asked.py",
        ]
    );
}

#[test]
fn a_star_import_of_a_package_counts_every_file_in_it_because_all_can_name_any() {
    assert_eq!(
        files_named(&[
            (
                "kit/asked.py",
                "from tools import *\n\ndef asked(given: int):\n    return numbers.double(given)\n",
            ),
            ("tools/__init__.py", "__all__ = ['numbers', 'deep.er']\n"),
            ("tools/numbers.py", "import other\n"),
            ("tools/deep/er.py", ""),
            ("toolset.py", ""),
            ("other.py", ""),
        ]),
        [
            "kit/asked.py",
            "other.py",
            "tools/__init__.py",
            "tools/deep/er.py",
            "tools/numbers.py",
        ]
    );
}

#[test]
fn a_file_that_may_import_by_a_computed_name_counts_every_file_of_the_library() {
    let ways = [
        "import importlib\n\ndef load(name):\n    return importlib.import_module(name)\n",
        "from importlib import import_module as load\n",
        "def load(name):\n    return __import__(name)\n",
        "def load(name):\n    return __lazy_import__(name)\n",
        "import builtins\n\ndef load(name):\n    return getattr(builtins, '__import__')(name)\n",
        "def load(name):\n    exec(f'import {name}')\n",
        "import sys\nsys.path.insert(0, 'vendored')\nimport thing\n",
    ];
    for way in ways {
        assert_eq!(
            files_named(&[
                ("kit/asked.py", ASKS_TEXTS),
                ("kit/texts.py", way),
                ("far/away.py", ""),
                ("vendored/thing.py", ""),
            ]),
            [
                "far/away.py",
                "kit/asked.py",
                "kit/texts.py",
                "vendored/thing.py"
            ],
            "{way}"
        );
    }
}

const ASKS_SHARED: &str =
    "from shared.numbers import double\n\ndef asked(given: int):\n    return double(given)\n";

#[test]
fn a_package_behind_a_link_has_its_files_in_the_header_and_an_edit_to_one_changes_its_line() {
    let with = |numbers: &str| {
        asked_in_linked(
            &[
                ("kit/asked.py", ASKS_SHARED),
                ("../shared/__init__.py", ""),
                ("../shared/numbers.py", numbers),
                ("../shared/unrelated.py", ""),
            ],
            &[("shared", "../shared")],
        )
    };
    let before = with(NUMBERS);
    assert!(
        before
            .files
            .keys()
            .eq(["kit/asked.py", "shared/__init__.py", "shared/numbers.py"])
    );
    let edited = with(&NUMBERS.replace("* 2", "* 3"));
    assert_eq!(changed(&before, &edited), ["shared/numbers.py"]);
}

#[test]
fn a_file_that_may_import_by_a_computed_name_counts_the_files_behind_a_link() {
    let asked = asked_in_linked(
        &[
            (
                "kit/asked.py",
                "import importlib\n\ndef asked(given: int):\n    return importlib.import_module('shared.numbers').double(given)\n",
            ),
            ("../shared/numbers.py", NUMBERS),
        ],
        &[("shared", "../shared")],
    );
    assert!(asked.files.keys().eq(["kit/asked.py", "shared/numbers.py"]));
}

#[test]
fn a_link_back_to_a_folder_above_it_ends_and_an_import_through_it_counts_every_file() {
    let with = |asked: &str| -> Vec<String> {
        asked_in_linked(
            &[
                ("kit/asked.py", asked),
                ("kit/numbers.py", NUMBERS),
                ("shared/numbers.py", NUMBERS),
                ("unrelated.py", ""),
            ],
            &[
                ("kit/again", ".."),
                ("kit/itself", "."),
                ("shared/up", "../.."),
            ],
        )
        .files
        .into_keys()
        .collect()
    };
    assert_eq!(with(ASKS_SHARED), ["kit/asked.py", "shared/numbers.py"]);
    let every_file = [
        "kit/asked.py",
        "kit/numbers.py",
        "shared/numbers.py",
        "unrelated.py",
    ];
    for import in [
        "from kit.again.shared.numbers import double",
        "from .itself.numbers import double",
        "from shared.up.src.shared.numbers import double",
        "from kit import *",
    ] {
        assert_eq!(
            with(&ASKS_SHARED.replace("from shared.numbers import double", import)),
            every_file,
            "{import}"
        );
    }
}

#[test]
fn a_compiled_module_is_a_file_of_the_library_that_may_import_any_other() {
    assert_eq!(
        files_named(&[
            ("kit/asked.py", ASKS_TEXTS),
            ("kit/texts.abi3.so", "not python"),
            ("kit/unrelated.py", ""),
            ("kit/__pycache__/unrelated.cpython-315.pyc", "a cache"),
        ]),
        ["kit/asked.py", "kit/texts.abi3.so", "kit/unrelated.py"]
    );
}

#[test]
fn files_that_import_each_other_are_each_named_once() {
    assert_eq!(
        files_named(&[
            ("kit/asked.py", ASKS_TEXTS),
            ("kit/texts.py", "from . import asked, texts\n"),
        ]),
        ["kit/asked.py", "kit/texts.py"]
    );
}

#[test]
fn a_package_counts_and_not_the_module_that_shares_its_name() {
    assert_eq!(
        files_named(&[
            ("kit/asked.py", ASKS_TEXTS),
            ("kit/texts/__init__.py", ""),
            ("kit/texts.py", ""),
        ]),
        ["kit/asked.py", "kit/texts/__init__.py"]
    );
}

#[test]
fn any_edit_to_a_file_that_is_reached_changes_its_line_and_no_other() {
    let with = |asked: &str, numbers: &str, unrelated: &str| {
        asked_in(&[
            ("kit/asked.py", asked),
            ("kit/texts.py", TEXTS),
            ("kit/numbers.py", numbers),
            ("kit/unrelated.py", unrelated),
        ])
    };
    let before = with(ASKS_TEXTS, NUMBERS, "");
    assert_eq!(before, with(ASKS_TEXTS, NUMBERS, "RATE = 3\n"));

    let numbers_edited = with(ASKS_TEXTS, &format!("{NUMBERS}\n"), "");
    assert_eq!(before.source, numbers_edited.source);
    assert_eq!(changed(&before, &numbers_edited), ["kit/numbers.py"]);

    let beside_it = with(&format!("{ASKS_TEXTS}\nRATE = 3\n"), NUMBERS, "");
    assert_eq!(before.source, beside_it.source);
    assert_eq!(changed(&before, &beside_it), ["kit/asked.py"]);

    let itself = with(&ASKS_TEXTS.replace("(given)", "(-given)"), NUMBERS, "");
    assert_ne!(before.source, itself.source);
    assert_eq!(changed(&before, &itself), ["kit/asked.py"]);
}

fn changed<'a>(before: &'a Described, after: &Described) -> Vec<&'a str> {
    assert!(before.files.keys().eq(after.files.keys()));
    before
        .files
        .iter()
        .filter(|(path, digest)| after.files[*path] != **digest)
        .map(|(path, _)| path.as_str())
        .collect()
}

#[test]
fn an_edited_decorator_changes_the_digest_of_the_functions_own_source() {
    let with = |size: &str| {
        asked_in(&[(
            "kit/asked.py",
            &format!(
                "import functools\n\n@functools.lru_cache({size})\ndef asked(given: int):\n    return given\n"
            ),
        )])
        .source
    };
    assert_ne!(with("1"), with("2"));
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
    let mut command = desk.command("record", &["--cases", "2"]);
    command.env("PATH", path_beginning_with(&bin));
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

#[test]
fn every_right_port_of_a_stable_function_is_the_same_on_drawn_inputs_of_any_seed() {
    let desk = Desk::with_the_fixtures();
    let functions = described_in(&desk);
    let library = desk.path("src");
    for (name, ports) in ported() {
        let function = the_function(&functions, &format!("catalogue.{name}:{name}"));
        let inputs = [7, u64::MAX].map(|seed| function.drawn_inputs(seed, 300).unwrap());
        let original = Original {
            library: &library,
            module: &function.module,
            function: name,
        };
        let AskedTwice { cases, unstable } =
            bench().ask_twice(&original, &inputs.concat()).unwrap();
        assert_eq!(unstable, 0, "{name}");
        for right in ports.right {
            assert_eq!(first_difference(right, &cases), None, "{name}");
        }
    }
}

#[test]
fn a_drawn_difference_names_the_seed_and_shows_the_inputs_that_seed_draws() {
    let desk = Desk::with_the_fixtures();
    desk.write(
        "wrong.rs",
        "pub fn page_count(_: i64, _: i64) -> i64 { -77 }",
    );
    let functions = described_in(&desk);
    let first_drawn = |seed: u64| {
        let function = the_function(&functions, PAGE_COUNT);
        written_input(&function.drawn_inputs(seed, 300).unwrap()[0])
    };
    let seed = u64::MAX.to_string();
    let args = [PAGE_COUNT, "--port", "wrong.rs", "--seed", &seed];
    Said::by(desk.command("compare", &args))
        .exits(DIFFERENT)
        .with(&format!("drawn with the seed {seed}\n"))
        .with(&format!(
            "the first difference, on line 1 of the drawn inputs\n  input:    {}\n",
            first_drawn(u64::MAX)
        ))
        .with("the smallest found that differs like the first, in ");
    assert_eq!(first_drawn(7), first_drawn(7));
    assert_ne!(first_drawn(7), first_drawn(u64::MAX));
}

#[test]
fn a_found_case_is_asked_only_if_its_answer_is_the_originals() {
    let desk = Desk::with_the_fixtures();
    let ports = const { &FUNCTIONS }
        .iter()
        .find(|function| function.name == "page_count")
        .and_then(|function| function.ports.as_ref())
        .unwrap();
    desk.write("right.rs", ports.right[0].code);
    desk.write("wrong.rs", "pub fn page_count(_: i64, _: i64) -> i64 { 2 }");
    let compare = |port: &str| {
        let args = [PAGE_COUNT, "--port", port, "--found", "found"];
        Said::by(desk.command("compare", &args))
    };
    compare("right.rs").exits(COULD_NOT_RUN);
    desk.write("found", "");
    compare("right.rs").exits(SAME).with("holds no case");

    desk.write(
        "found",
        "whole 6\twhole 4\t=> whole 2\nwhole 9\twhole 4\t=> whole 3\n",
    );
    compare("right.rs").exits(SAME);
    compare("wrong.rs")
        .exits(DIFFERENT)
        .with("on line 2 of the found cases\n  input:    whole 9\twhole 4\n");

    desk.write(
        "found",
        "whole 6\twhole 4\t=> whole 2\nwhole 9\twhole 4\t=> whole 2\n",
    );
    compare("wrong.rs").exits(DIFFERENT).with(
        "line 2 of found does not hold the original's answer\n  input:    whole 9\twhole 4\n  kept:     whole 2\n  original: whole 3\n",
    );
    desk.write("found", "whole 6, whole 4: whole 2\n");
    compare("right.rs")
        .exits(DIFFERENT)
        .with("line 1 of found is not an input and its answer");
}
