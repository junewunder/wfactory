#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::time::Duration;

use py_to_rs_factory::{
    Bench, Exchanged, Kind, Original, Rulings, SearchEnd, Shrunk, Verdict, draw, read_input,
};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_py-to-rs-factory");
const DIFFERENT: i32 = 1;
const ROOMY: usize = 1000;
const COUNTS_LETTERS: &str = "def asked(text: str) -> int:\n    return len(text)\n";
const COUNTS_BYTES: &str = "pub fn asked(text: &str) -> usize { text.len() }";
const ONE_MORE: &str = "pub fn asked(size: i64) -> i64 { size + 1 }";

struct Desk {
    dir: tempfile::TempDir,
}

impl Desk {
    fn holding(python: &str, port: &str) -> Desk {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/asked.py"), python).unwrap();
        std::fs::write(dir.path().join("port.rs"), port).unwrap();
        Desk { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn shrink(&self, input: &str, most_tries: usize) -> Shrunk {
        self.shrink_within(Duration::from_secs(60), input, most_tries)
    }

    fn shrink_within(&self, answers_within: Duration, input: &str, most_tries: usize) -> Shrunk {
        let bench = Bench {
            answers_within,
            ..Bench::default()
        };
        let (library, port) = (self.path("src"), self.path("port.rs"));
        let original = Original {
            library: &library,
            module: "asked",
            function: "asked",
        };
        let verdict = bench.judge(&original, &port, &[read_input(input).unwrap()]);
        let Verdict::Different { first, .. } = verdict else {
            panic!("{verdict:?}");
        };
        let described = bench.describe(&library).unwrap();
        let takes = described.function("asked", "asked").unwrap().takes();
        let rulings = Rulings::none("asked:asked");
        let mut shrinker = bench
            .shrinker(original, &port, takes.unwrap(), &rulings)
            .unwrap();
        shrinker.shrink(&first, most_tries)
    }

    fn compare(&self, input: &str, more: &[&str]) -> String {
        std::fs::write(self.path("inputs"), format!("{input}\n")).unwrap();
        let output = command_in_world(FACTORY, self.dir.path())
            .args(["compare", "asked:asked", "--library", "src"])
            .args(["--port", "port.rs", "--inputs", "inputs"])
            .args(more)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.path("state"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(DIFFERENT), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

fn at_once<Case: Send>(cases: impl IntoIterator<Item = Case>, check: impl Fn(Case) + Sync) {
    std::thread::scope(|scope| {
        for case in cases {
            scope.spawn(|| check(case));
        }
    });
}

fn one_letter_among_200() -> String {
    format!(
        "text \"{}\\u{{e9}}{}\"",
        "ab c".repeat(37),
        "x-7".repeat(17)
    )
}

#[test]
fn a_long_text_that_differs_by_one_letter_shrinks_to_it_and_is_printed_beside_the_first() {
    let long = one_letter_among_200();
    let [Exchanged::Text(text)] = &read_input(&long).unwrap()[..] else {
        panic!("{long}");
    };
    assert_eq!(text.chars().count(), 200);
    let said = Desk::holding(COUNTS_LETTERS, COUNTS_BYTES).compare(&long, &[]);
    let (_, first) = said.split_once("the first difference, ").unwrap();
    assert!(
        first.contains("  original: whole 200\n  port:     whole 201\n"),
        "{said}"
    );
    let (_, smallest) = first
        .split_once("the smallest found that differs like the first, in ")
        .unwrap_or_else(|| panic!("{said}"));
    assert!(
        smallest.ends_with(
            " tries\n  input:    text \"\\u{e9}\"\n  original: whole 1\n  port:     whole 2\n"
        ),
        "{said}"
    );
}

#[test]
fn at_the_limit_the_best_so_far_is_printed_and_the_search_says_it_stopped() {
    let desk = Desk::holding(COUNTS_LETTERS, COUNTS_BYTES);
    let long = one_letter_among_200();
    let shrunk = desk.shrink(&long, 3);
    assert_eq!(shrunk.end, SearchEnd::AtTheLimit);
    assert_eq!(
        (shrunk.tries, shrunk.is_smaller, shrunk.original.as_str()),
        (3, true, "whole 100")
    );
    let said = desk.compare(&long, &["--tries", "3"]);
    assert!(
        said.contains("differs like the first, in 3 tries. The search stopped there, so a smaller one may exist: that is the limit\n")
            && said.contains(&format!("  input:    {}\n", shrunk.input)),
        "{said}"
    );
}

#[test]
fn a_size_shrinks_to_the_smallest_its_annotation_covers_and_no_further() {
    let cases = [
        ("int", "whole 40", "whole 0"),
        ("Annotated[int, Ge(1)]", "whole 40", "whole 1"),
        ("Annotated[int, Gt(1), Lt(50)]", "whole 40", "whole 2"),
        ("Annotated[int, Le(-3)]", "whole -40", "whole -3"),
        ("Annotated[int, Ge(1)]", "whole -40", "whole 1"),
    ];
    at_once(cases, |(annotation, first, smallest)| {
        let python = format!("def asked(size: '{annotation}') -> int:\n    return size\n");
        let shrunk = Desk::holding(&python, ONE_MORE).shrink(first, ROOMY);
        assert_eq!(shrunk.input, smallest, "{annotation}: {shrunk:?}");
        assert_eq!(shrunk.end, SearchEnd::NothingSmallerDiffers);
    });
}

#[test]
fn only_covered_sizes_are_drawn_and_bounds_nobody_can_read_are_refused() {
    let drawn = |annotation: &str| -> Vec<i64> {
        draw(&[Kind::annotated(annotation).unwrap()], 7, 500)
            .into_iter()
            .map(|input| match &input[..] {
                [Exchanged::Whole(digits)] => digits.parse().unwrap(),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let sizes = drawn("typing.Annotated[int, annotated_types.Ge(1)]");
    assert!(sizes.iter().all(|size| *size >= 1), "{sizes:?}");
    assert!(sizes.contains(&1));
    let few = drawn("Annotated[int, Ge(2), Le(4)]");
    assert!([2, 3, 4].iter().all(|size| few.contains(size)));
    assert!(few.iter().all(|size| (2..=4).contains(size)), "{few:?}");
    for unread in [
        "Annotated[int, Even()]",
        "Annotated[int, Ge(LEAST)]",
        "Annotated[int, Ge(3), Le(2)]",
        "Annotated[str, Ge(1)]",
    ] {
        assert_eq!(Kind::annotated(unread), None, "{unread}");
    }
}

#[test]
fn a_difference_never_shrinks_into_another_fault() {
    let doubles = "return size * 2";
    let right_above_two =
        "pub fn asked(size: i64) -> i64 { match size { 0..=2 => @, _ => size * 2 + 1 } }";
    let cases = [
        (
            "the original raises on smaller ones",
            "if size < 3: raise ValueError(size)\n    return size * 2",
            String::from("pub fn asked(size: i64) -> i64 { size * 2 + 1 }"),
        ),
        (
            "the original varies on smaller ones",
            "return hash('a') if size < 3 else size * 2",
            String::from("pub fn asked(size: i64) -> i64 { size * 2 + 1 }"),
        ),
        (
            "the port panics on smaller ones",
            doubles,
            right_above_two.replace('@', "panic!(\"too small\")"),
        ),
        (
            "the port ends on smaller ones",
            doubles,
            right_above_two.replace('@', "std::process::exit(0)"),
        ),
        (
            "the port cannot take smaller ones",
            "return size * 2",
            String::from(
                "pub struct Size(i64);\nimpl crate::driver::Given<'_> for Size { fn given(value: &crate::exchange::Exchanged) -> Option<Size> { <i64 as crate::driver::Given>::given(value).filter(|size| *size > 2).map(Size) } }\npub fn asked(size: Size) -> i64 { size.0 * 2 + 1 }",
            ),
        ),
    ];
    at_once(cases, |(why, body, port)| {
        let python = format!("def asked(size: int) -> int:\n    {body}\n");
        let shrunk = Desk::holding(&python, &port).shrink("whole 40", ROOMY);
        assert_eq!(
            (shrunk.input.as_str(), shrunk.port.as_str()),
            ("whole 3", "whole 7"),
            "{why}: {shrunk:?}"
        );
    });
}

#[test]
fn a_raise_and_a_panic_shrink_to_smaller_ones_of_the_same_sort() {
    let cases = [
        (
            "if size > 8: raise KeyError\n    if size > 2: raise ValueError\n    return 0",
            "pub fn asked(_: i64) -> i64 { 0 }",
            "whole 9",
        ),
        (
            "return 0",
            "pub fn asked(size: i64) -> i64 { if size > 8 { panic!(\"no room for {size}\") } if size > 2 { panic!(\"too many\") } 0 }",
            "whole 9",
        ),
    ];
    at_once(cases, |(body, port, smallest)| {
        let python = format!("def asked(size: int) -> int:\n    {body}\n");
        let shrunk = Desk::holding(&python, port).shrink("whole 40", ROOMY);
        assert_eq!(shrunk.input, smallest, "{shrunk:?}");
    });
}

#[test]
fn every_argument_shrinks_and_one_that_may_be_nothing_becomes_nothing() {
    let python =
        "def asked(text: str, size: int | None, real: float, truth: bool) -> int:\n    return 0\n";
    let port = "pub fn asked(_: &str, _: Option<i64>, real: f64, _: bool) -> i64 { if real >= 2.5 { 1 } else { 0 } }";
    let shrunk = Desk::holding(python, port)
        .shrink("text \"abc\"\twhole 9\treal 1234.5678\ttruth true", ROOMY);
    assert_eq!(shrunk.input, "text \"\"\tnothing\treal 12.0\ttruth false");
}

#[test]
fn an_argument_left_to_its_default_does_not_keep_the_others_from_shrinking() {
    let python = "def asked(size: int, more: int = 0) -> int:\n    return size + more\n";
    let said = Desk::holding(python, ONE_MORE).compare("whole 40", &[]);
    assert!(
        said.ends_with("  input:    whole 0\n  original: whole 0\n  port:     whole 1\n"),
        "{said}"
    );
}

#[test]
fn a_port_that_gives_no_answer_in_time_ends_the_search_with_what_was_found() {
    let cases = [("5..", 0, "whole 40"), ("4..=6", 4, "whole 10")];
    at_once(cases, |(loops_on, tries, smallest)| {
        let port = format!(
            "pub fn asked(size: i64) -> i64 {{ match size {{ 0 => 0, {loops_on} => loop {{ std::thread::park() }}, _ => size + 1 }} }}"
        );
        let shrunk = Desk::holding("def asked(size: int) -> int:\n    return size\n", &port)
            .shrink_within(Duration::from_secs(5), "whole 40", ROOMY);
        assert!(matches!(shrunk.end, SearchEnd::GaveUp { .. }), "{shrunk:?}");
        assert_eq!((shrunk.tries, shrunk.input.as_str()), (tries, smallest));
    });
}

#[test]
fn a_function_that_does_not_say_what_it_takes_is_not_shrunk_and_the_reason_is_given() {
    let said =
        Desk::holding("def asked(size):\n    return size\n", ONE_MORE).compare("whole 40", &[]);
    assert!(
        said.contains("no smaller input was tried: its argument size has no type"),
        "{said}"
    );
    assert!(said.ends_with("  input:    whole 40\n  original: whole 40\n  port:     whole 41\n"));
}
