#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../fixtures/mod.rs"]
mod fixtures;

use fixtures::catalogue::{FUNCTIONS, PACKAGE};
use fixtures::{Function, Input, Ports, write_library};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use py_to_rs_factory::{Exchanged, written_input};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_py-to-rs-factory");
const OUTPUT_TAIL_BYTES: usize = 4000;
const ROOMY_SECONDS: &str = "60";
const SAME: i32 = 0;
const DIFFERENT: i32 = 1;
const COULD_NOT_RUN: i32 = 75;

struct Bench {
    dir: tempfile::TempDir,
    original: String,
}

impl Bench {
    fn of(function: &Function) -> Bench {
        let dir = tempfile::tempdir().unwrap();
        write_library(dir.path()).unwrap();
        let name = function.name;
        Bench::over(dir, &format!("{PACKAGE}.{name}:{name}"))
    }

    fn asking(python: &str) -> Bench {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/asked.py"), python).unwrap();
        Bench::over(dir, "asked:asked")
    }

    fn over(dir: tempfile::TempDir, original: &str) -> Bench {
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        Bench {
            dir,
            original: String::from(original),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn command(&self, port: &str, inputs: &str) -> Command {
        self.command_within(ROOMY_SECONDS, port, inputs)
    }

    fn command_within(&self, seconds: &str, port: &str, inputs: &str) -> Command {
        std::fs::write(self.path("port.rs"), port).unwrap();
        std::fs::write(self.path("inputs"), inputs).unwrap();
        let mut command = command_in_world(FACTORY, self.dir.path());
        command
            .args(["compare", &self.original, "--seconds", seconds])
            .arg("--library")
            .arg(self.path("src"))
            .arg("--port")
            .arg(self.path("port.rs"))
            .arg("--inputs")
            .arg(self.path("inputs"))
            .current_dir(self.path("root"))
            .env("WF_STATE_DIR", self.path("state"));
        command
    }

    fn compare(&self, port: &str, inputs: &str) -> Said {
        Said::by(self.command(port, inputs))
    }

    fn compare_within(&self, seconds: &str, port: &str, inputs: &str) -> Said {
        Said::by(self.command_within(seconds, port, inputs))
    }
}

#[derive(Debug)]
struct Said {
    exit_code: Option<i32>,
    tail: String,
}

impl Said {
    fn by(mut command: Command) -> Said {
        let Output {
            status,
            stdout,
            stderr,
        } = command.output().unwrap();
        let whole = [stdout, stderr].concat();
        let tail = &whole[whole.len().saturating_sub(OUTPUT_TAIL_BYTES)..];
        Said {
            exit_code: status.code(),
            tail: String::from_utf8_lossy(tail).into_owned(),
        }
    }

    #[track_caller]
    fn exits(self, exit_code: i32) -> Said {
        assert_eq!(self.exit_code, Some(exit_code), "{}", self.tail);
        self
    }

    #[track_caller]
    fn with(self, words: &str) -> Said {
        assert!(self.tail.contains(words), "no {words:?} in: {}", self.tail);
        self
    }

    #[track_caller]
    fn ends_with(self, input: &str, original: &str, port: &str) -> Said {
        let last = format!("  input:    {input}\n  original: {original}\n  port:     {port}\n");
        assert!(
            self.tail.ends_with(&last),
            "{} does not end with {last}",
            self.tail
        );
        self
    }
}

fn at_once<Case: Send>(cases: impl IntoIterator<Item = Case>, check: impl Fn(Case) + Sync) {
    std::thread::scope(|scope| {
        for case in cases {
            scope.spawn(|| check(case));
        }
    });
}

fn ported() -> impl Iterator<Item = (&'static Function, &'static Ports)> {
    const { &FUNCTIONS }
        .iter()
        .filter_map(|function| Some((function, function.ports.as_ref()?)))
}

fn line(input: Input) -> String {
    let input: Vec<Exchanged> = input.iter().copied().map(Exchanged::from).collect();
    written_input(&input)
}

fn lines(inputs: &[Input]) -> String {
    inputs
        .iter()
        .map(|input| format!("{}\n", line(input)))
        .collect()
}

fn page_count() -> (Bench, &'static str) {
    let (function, ports) = ported()
        .find(|(function, _)| function.name == "page_count")
        .unwrap();
    (Bench::of(function), ports.right[0].code)
}

const SEVEN_BY_TWO: &str = "whole 7\twhole 2\n";
const UNUSED: &str = "pub fn asked(_: i64) -> i64 { 0 }";

#[test]
fn every_right_port_is_the_same_on_every_listed_input() {
    std::thread::scope(|scope| {
        for (function, ports) in ported() {
            for right in ports.right {
                scope.spawn(move || {
                    let inputs = ports.every_input();
                    Bench::of(function)
                        .compare(right.code, &lines(&inputs))
                        .exits(SAME)
                        .with("not compared: the messages of exceptions, printed output, changes to the arguments")
                        .with(&format!("same: the answers to all {} inputs", inputs.len()));
                });
            }
        }
    });
}

#[test]
fn every_wrong_port_differs_only_on_the_input_that_shows_its_mistake() {
    std::thread::scope(|scope| {
        for (function, ports) in ported() {
            assert!(!ports.ordinary.is_empty(), "{}", function.name);
            for wrong in ports.wrong {
                scope.spawn(move || {
                    let mut inputs = ports.ordinary.to_vec();
                    inputs.push(wrong.shown_by);
                    let said = Bench::of(function)
                        .compare(wrong.port.code, &lines(&inputs))
                        .exits(DIFFERENT)
                        .with(&format!(
                            "different: 1 of the {} inputs asked",
                            inputs.len()
                        ));
                    let (_, first) = said.tail.split_once("the first difference, ").unwrap();
                    let first: Vec<&str> = first.lines().skip(1).take(3).collect();
                    assert_eq!(first[0], format!("  input:    {}", line(wrong.shown_by)));
                    let original = first[1].strip_prefix("  original: ").unwrap();
                    let port = first[2].strip_prefix("  port:     ").unwrap();
                    assert_ne!(original, port, "{}", wrong.mistake);
                });
            }
        }
    });
}

#[test]
fn the_last_lines_name_the_input_and_both_answers() {
    let (bench, _) = page_count();
    let wrong = "pub fn page_count(_: i64, _: i64) -> Result<i64, &'static str> { Ok(9) }";
    bench
        .compare(wrong, "whole 7\twhole 2\nwhole 7\twhole 0\n")
        .exits(DIFFERENT)
        .with("the last difference, on line 2 of the inputs")
        .with("original: raises ZeroDivisionError")
        .with("the first difference, on line 1 of the inputs\n  input:    whole 7\twhole 2\n  original: whole 4\n  port:     whole 9\nthe smallest found that differs like the first")
        .ends_with("whole 0\twhole 1", "whole 0", "whole 9");
}

#[test]
fn a_long_difference_still_fits_in_the_output_a_session_sees() {
    let long = "a".repeat(20_000);
    Bench::asking("def asked(text):\n    return text + 'b' + text\n")
        .compare(
            "pub fn asked(text: &str) -> String { format!(\"{text}c{text}\") }",
            &format!("text \"{long}\"\ntext \"{long}\"\n"),
        )
        .exits(DIFFERENT)
        .with("not compared: ")
        .with("the first difference, on line 1 of the inputs\n  input:    text \"aaa")
        .with("aba")
        .with("aca");
}

#[test]
fn long_differences_and_the_smaller_ones_found_fit_in_the_output_a_session_sees_together() {
    let long = "a".repeat(2000);
    Bench::asking(
        "def asked(text: str) -> str:\n    return text + ('b' if len(text) >= 1500 else 'c') + text\n",
    )
    .compare(
        "pub fn asked(text: &str) -> String { format!(\"{text}c{text}\") }",
        &format!("text \"{long}\"\ntext \"{long}a\"\n"),
    )
    .exits(DIFFERENT)
    .with("not compared: ")
    .with("the smallest found that differs like the last, in ")
    .with("the smallest found that differs like the first, in ")
    .with("[characters 1 to 190 of 1507]");
}

#[test]
fn a_port_that_does_not_compile_is_different_in_the_compilers_words() {
    let (bench, _) = page_count();
    bench
        .compare(
            "pub fn page_count(items: i64, per_page: i64) -> i64 {",
            SEVEN_BY_TWO,
        )
        .exits(DIFFERENT)
        .with("does not compile")
        .with("unclosed delimiter");
}

#[test]
fn a_port_that_uses_a_crate_does_not_compile() {
    let (bench, _) = page_count();
    bench
        .compare("use regex::Regex;", SEVEN_BY_TWO)
        .exits(DIFFERENT)
        .with("regex");
}

#[test]
fn a_port_that_was_not_written_is_different() {
    let (bench, right) = page_count();
    let command = bench.command(right, SEVEN_BY_TWO);
    std::fs::remove_file(bench.path("port.rs")).unwrap();
    Said::by(command)
        .exits(DIFFERENT)
        .with("there is no port at ");
}

#[test]
fn a_port_that_was_not_written_does_not_hide_what_could_not_run() {
    let cases = [
        (COUNTS_ON, "", "there are no inputs to compare on"),
        ("asks = 1\n", "whole 1\n", "has no attribute 'asked'"),
        (LISTS, "whole 1\n", "no way to write down [1]"),
    ];
    at_once(cases, |(python, inputs, why)| {
        let bench = Bench::asking(python);
        let command = bench.command(UNUSED, inputs);
        std::fs::remove_file(bench.path("port.rs")).unwrap();
        Said::by(command).exits(COULD_NOT_RUN).with(why);
    });
}

fn path_with(bench: &Bench, programs: &[&str]) -> PathBuf {
    let bin = bench.path("bin");
    std::fs::create_dir(&bin).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    for program in programs {
        let found = std::env::split_paths(&path)
            .map(|dir| dir.join(program))
            .find(|found| found.is_file())
            .unwrap();
        symlink(found, bin.join(program)).unwrap();
    }
    bin
}

fn compare_with_path(bench: &Bench, port: &str, bin: &Path) -> Said {
    let mut command = bench.command(port, SEVEN_BY_TWO);
    command.env("PATH", bin);
    Said::by(command)
}

#[test]
fn a_missing_rustc_or_python3_could_not_run() {
    let (bench, right) = page_count();
    let bin = path_with(&bench, &["python3", "git"]);
    compare_with_path(&bench, right, &bin)
        .exits(COULD_NOT_RUN)
        .with("rustc: ");
    let (bench, right) = page_count();
    let bin = path_with(&bench, &["rustc", "git"]);
    compare_with_path(&bench, right, &bin)
        .exits(COULD_NOT_RUN)
        .with("python3: ");
}

#[test]
fn a_rustc_that_builds_nothing_could_not_run() {
    let (bench, right) = page_count();
    let bin = path_with(&bench, &["python3", "git"]);
    for (exit_code, why) in [
        (1, "does not build an empty program"),
        (101, "did not finish building the port"),
    ] {
        os::write_program(
            bin.join("rustc"),
            format!("#!/bin/sh\necho no toolchain is installed >&2\nexit {exit_code}\n"),
        )
        .unwrap();
        compare_with_path(&bench, right, &bin)
            .exits(COULD_NOT_RUN)
            .with(why)
            .with("no toolchain is installed");
    }
}

#[test]
fn an_original_that_cannot_be_loaded_could_not_run() {
    let cases = [
        ("def asked(:\n", "SyntaxError"),
        (
            "import no_such_module\n",
            "No module named 'no_such_module'",
        ),
        ("raise SystemExit(0)\n", "ended without an answer"),
        ("asks = 1\n", "has no attribute 'asked'"),
    ];
    at_once(cases, |(python, why)| {
        Bench::asking(python)
            .compare("this does not compile either", "whole 1\n")
            .exits(COULD_NOT_RUN)
            .with("the original asked:asked was not loaded")
            .with(why);
    });
}

#[test]
fn an_original_that_gives_no_answer_could_not_run() {
    let cases = [
        ("while True: pass", "gave no answer within 3 seconds"),
        ("import os; os._exit(3)", "exit status: 3"),
        ("return [given]", "no way to write down [1]"),
    ];
    at_once(cases, |(body, why)| {
        Bench::asking(&format!("def asked(given):\n    {body}\n"))
            .compare_within("3", UNUSED, "whole 1\n")
            .exits(COULD_NOT_RUN)
            .with(why)
            .with("on input 1: whole 1");
    });
}

const COUNTS_ON: &str = "def asked(given):\n    return given + 1\n";
const LISTS: &str = "def asked(given):\n    return [given]\n";
const LISTS_ABOVE_ONE: &str = "def asked(given):\n    return [given] if given > 1 else None\n";

#[test]
fn a_right_port_whose_answer_cannot_be_written_down_could_not_run() {
    let cases = [
        (
            LISTS,
            "pub fn asked(given: i64) -> Vec<i64> { vec![given] }",
            "whole 1\n",
            "no way to write down [1]",
            "on input 1: whole 1",
        ),
        (
            LISTS_ABOVE_ONE,
            "pub fn asked(given: i64) -> Option<Vec<i64>> { (given > 1).then(|| vec![given]) }",
            "whole 1\nwhole 2\n",
            "no way to write down [2]",
            "on input 2: whole 2",
        ),
    ];
    at_once(cases, |(original, right, inputs, why, input)| {
        Bench::asking(original)
            .compare(right, inputs)
            .exits(COULD_NOT_RUN)
            .with(why)
            .with(input);
    });
}

#[test]
fn an_original_that_falls_silent_leaves_an_earlier_difference_standing() {
    let bench = Bench::asking(LISTS_ABOVE_ONE);
    bench
        .compare(UNUSED, "whole 1\nwhole 2\n")
        .exits(DIFFERENT)
        .with("different: 1 of the 1 inputs asked, of 2 in all")
        .ends_with("whole 1", "nothing", "whole 0");
    bench
        .compare("pub fn asked(_: i64) {}", "whole 1\nwhole 2\n")
        .exits(COULD_NOT_RUN)
        .with("no way to write down [2]");
}

#[test]
fn a_port_that_loops_on_one_input_is_stopped_and_named() {
    let loops = "pub fn asked(given: i64) -> i64 { while given == 3 {} given + 1 }";
    Bench::asking(COUNTS_ON)
        .compare_within("3", loops, "whole 1\nwhole 2\nwhole 3\nwhole 4\n")
        .exits(DIFFERENT)
        .with("different: 1 of the 3 inputs asked, of 4 in all")
        .with("on line 3 of the inputs")
        .ends_with(
            "whole 3",
            "whole 4",
            "gave no answer within 3 seconds and was stopped",
        );
}

#[test]
fn a_port_that_loops_after_a_first_difference_is_named_too() {
    let loops = "pub fn asked(given: i64) -> i64 { while given == 3 {} given }";
    Bench::asking(COUNTS_ON)
        .compare_within("3", loops, "whole 1\nwhole 2\nwhole 3\n")
        .exits(DIFFERENT)
        .with("the last difference, on line 3 of the inputs\n  input:    whole 3\n")
        .with("port:     gave no answer within 3 seconds and was stopped")
        .ends_with("whole 1", "whole 2", "whole 1");
}

#[test]
fn a_port_that_panics_exits_or_overflows_its_stack_is_different() {
    let cases = [
        ("panic!(\"no {given}\")", "panics no 1"),
        (
            "std::process::exit(0)",
            "ended without an answer (exit status: 0)",
        ),
        (
            "fn deep(at: i64) -> i64 { std::hint::black_box(deep(at + 1)) + 1 } deep(given)",
            "has overflowed its stack",
        ),
    ];
    at_once(cases, |(body, why)| {
        Bench::asking(COUNTS_ON)
            .compare(
                &format!("pub fn asked(given: i64) -> i64 {{ {body} }}"),
                "whole 1\n",
            )
            .exits(DIFFERENT)
            .with(why);
    });
}

const KILLED_ON_TWO: &str = "pub fn asked(given: i64) -> i64 { if given == 2 { std::process::Command::new(\"/bin/sh\").args([\"-c\", \"kill -9 $PPID\"]).status().unwrap(); } given + 1 }";

#[test]
fn a_port_killed_from_outside_could_not_run() {
    Bench::asking(COUNTS_ON)
        .compare(KILLED_ON_TWO, "whole 1\nwhole 2\n")
        .exits(COULD_NOT_RUN)
        .with("was killed from outside")
        .with("on input 2: whole 2");
}

#[test]
fn a_port_killed_after_a_first_difference_is_different() {
    Bench::asking("def asked(given):\n    return given\n")
        .compare(KILLED_ON_TWO, "whole 1\nwhole 2\n")
        .exits(DIFFERENT)
        .with("different: 1 of the 1 inputs asked, of 2 in all")
        .ends_with("whole 1", "whole 1", "whole 2");
}

#[test]
fn an_input_the_ports_type_cannot_hold_is_a_difference() {
    Bench::asking(COUNTS_ON)
        .compare(
            "pub fn asked(given: i64) -> i64 { given + 1 }",
            "whole 9223372036854775808\n",
        )
        .exits(DIFFERENT)
        .ends_with(
            "whole 9223372036854775808",
            "whole 9223372036854775809",
            "cannot take whole 9223372036854775808 as i64",
        );
}

#[test]
fn no_inputs_and_inputs_nobody_can_read_could_not_run() {
    let (bench, right) = page_count();
    for (inputs, why) in [
        ("", "there are no inputs to compare on"),
        ("\n", "inputs:1: not an input"),
        (
            "whole 7\twhole 2\nwhole seven\twhole 2\n",
            "inputs:2: not an input",
        ),
        ("text \"\\u{d800}\"\n", "inputs:1: not an input"),
        ("whole 7\twhole 2\nwhole 7\n", "input 2 has 1 arguments"),
    ] {
        bench.compare(right, inputs).exits(COULD_NOT_RUN).with(why);
    }
}

#[test]
fn values_that_are_easily_lost_survive_the_exchange() {
    let echoes =
        Bench::asking("def asked(text, real):\n    return text if real == 0.5 else real\n");
    let texts = "text \"\"\treal 0.5\ntext \"\\u{a}\"\treal 0.5\ntext \" a\\u{9}\\u{d}\\u{5c}\\u{0}\\u{2028}\\\"\"\treal 0.5\ntext \"😀𐐀\"\treal 0.5\n"
        .replace("\\\"", "\"");
    let text_only = "pub fn asked(text: &str, _: f64) -> String { String::from(text) }";
    echoes.compare(text_only, &texts).exits(SAME);
    let reals = "text \"\"\treal nan\ntext \"\"\treal -0.0\ntext \"\"\treal 0.0\ntext \"\"\treal inf\ntext \"\"\treal -inf\ntext \"\"\treal 5e-324\ntext \"\"\treal 1.7976931348623157e308\ntext \"\"\treal 0.1\n";
    let real_only = "pub fn asked(_: &str, real: f64) -> f64 { real }";
    echoes.compare(real_only, reals).exits(SAME);
}

#[test]
fn values_that_look_alike_are_told_apart() {
    let cases = [
        ("-0.0", "0.0", "real -0.0", "real 0.0"),
        ("0", "0.0", "whole 0", "real 0.0"),
        ("float('nan')", "0.0", "real NaN", "real 0.0"),
        ("''", "\"\\n\"", "text \"\"", "text \"\\u{a}\""),
        (
            "'\\U0001f600'",
            "\"\\u{fffd}\"",
            "text \"\\u{1f600}\"",
            "text \"\\u{fffd}\"",
        ),
        ("True", "1_i64", "truth true", "whole 1"),
        ("None", "\"\"", "nothing", "text \"\""),
    ];
    at_once(cases, |(original, port, original_said, port_said)| {
        Bench::asking(&format!("def asked(given):\n    return {original}\n"))
            .compare(
                &format!("pub fn asked(_: i64) -> impl crate::driver::Answer {{ {port} }}"),
                "whole 1\n",
            )
            .exits(DIFFERENT)
            .ends_with("whole 1", original_said, port_said);
    });
}

#[test]
fn what_either_side_prints_or_says_in_an_exception_is_not_compared() {
    Bench::asking(
        "def asked(given):\n    print('whole 5', flush=True)\n    raise ValueError(f'not {given}')\n",
    )
    .compare(
        "pub fn asked(_: i64) -> Result<i64, &'static str> { println!(\"whole 6\"); eprintln!(\"ready\"); Err(\"ValueError\") }",
        "whole 1\nwhole 2\n",
    )
    .exits(SAME);
}

#[test]
fn a_scratch_directory_inside_a_work_tree_is_refused() {
    let (bench, right) = page_count();
    let mut command = bench.command(right, SEVEN_BY_TWO);
    command.env("TMPDIR", bench.path("root"));
    Said::by(command)
        .exits(COULD_NOT_RUN)
        .with("point TMPDIR outside it");
}

#[test]
fn an_empty_git_directory_above_the_scratch_directory_is_not_a_work_tree() {
    let (bench, right) = page_count();
    let scratch = bench.path("top/tmp");
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::create_dir(bench.path("top/.git")).unwrap();
    let mut command = bench.command(right, SEVEN_BY_TWO);
    command.env("TMPDIR", &scratch);
    Said::by(command).exits(SAME);
}
