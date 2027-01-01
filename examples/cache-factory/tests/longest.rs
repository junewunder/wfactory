#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_cache-factory");
const BESIDE_IT: &str = env!("CARGO_BIN_EXE_longest-lines");
const BUILT_AT: &str = "harness/target/release/cache-factory";

struct Checkout {
    dir: tempfile::TempDir,
    root: PathBuf,
}

impl Checkout {
    fn new() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("sources")).unwrap();
        let checkout = Checkout { dir, root };
        checkout.git(&["init", "-q", "-b", "main"]);
        for (name, text) in [("a", "one\nthree"), ("b", "four"), ("c", "")] {
            checkout.source(name, text);
        }
        checkout
    }

    fn with_a_harness(runs: &str) -> Checkout {
        let checkout = Checkout::new();
        let built = checkout.root.join(BUILT_AT);
        os::write_program(&built, format!("#!/bin/sh\n{runs}\n")).unwrap();
        checkout
    }

    fn git(&self, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    fn source(&self, name: &str, text: &str) {
        std::fs::write(self.root.join("sources").join(name), text).unwrap();
    }

    fn run(&self, program: &str, args: &[&str], within: &Path) -> Output {
        let output = command_in_world(program, self.dir.path())
            .args(args)
            .current_dir(within)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        output
    }

    fn by_the_factory(&self) -> String {
        let args = ["longest", "--sources", "sources"];
        said(&self.run(FACTORY, &args, &self.root))
    }

    fn beside_it(&self, within: &Path) -> (String, String) {
        let output = self.run(BESIDE_IT, &["sources", BUILT_AT], within);
        let errors = String::from_utf8(output.stderr.clone()).unwrap();
        (said(&output), errors)
    }
}

fn said(output: &Output) -> String {
    String::from_utf8(output.stdout.clone())
        .unwrap()
        .trim()
        .to_owned()
}

fn the_factory() -> String {
    format!("exec {FACTORY} \"$@\"")
}

#[test]
fn a_change_to_one_file_has_only_that_one_measured_again() {
    let checkout = Checkout::new();
    let all = "a 5\nb 4\nc 0\n";
    assert_eq!(checkout.by_the_factory(), format!("{all}measured 3 of 3"));
    assert_eq!(checkout.by_the_factory(), format!("{all}measured 0 of 3"));
    checkout.source("b", "longer");
    assert_eq!(checkout.by_the_factory(), "a 5\nb 6\nc 0\nmeasured 1 of 3");
}

#[test]
fn a_program_without_wf_shares_what_the_factory_kept_and_from_any_work_tree() {
    let checkout = Checkout::with_a_harness(&the_factory());
    checkout.by_the_factory();
    let (said, errors) = checkout.beside_it(&checkout.root);
    assert_eq!(
        (said.as_str(), errors.as_str()),
        ("a 5\nb 4\nc 0\nmeasured 0 of 3", "")
    );
    checkout.git(&["add", "sources"]);
    checkout.git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "-qm",
        "sources",
    ]);
    checkout.git(&["worktree", "add", "-q", "../other"]);
    let other = checkout.dir.path().join("other");
    std::fs::write(other.join("sources").join("c"), "1").unwrap();
    let (said, errors) = checkout.beside_it(&other);
    assert_eq!(
        (said.as_str(), errors.as_str()),
        ("a 5\nb 4\nc 1\nmeasured 1 of 3", "")
    );
}

#[test]
fn without_a_harness_that_answers_everything_is_measured_and_it_says_why() {
    let all = "a 5\nb 4\nc 0\nmeasured 3 of 3";
    for (checkout, why) in [
        (Checkout::new(), "no build of the harness was found"),
        (
            Checkout::with_a_harness("exit 0"),
            "ended or fell silent without an answer",
        ),
        (
            Checkout::with_a_harness("echo too old >&2; exit 2"),
            "too old",
        ),
        (
            Checkout::with_a_harness(&the_factory()),
            "holds no wf state database",
        ),
    ] {
        let (said, errors) = checkout.beside_it(&checkout.root);
        assert_eq!(said, all);
        assert!(errors.contains(why), "{errors}");
    }
}

#[test]
fn a_harness_that_ends_and_leaves_a_process_with_its_pipes_open_holds_nothing_up() {
    let checkout = Checkout::with_a_harness("sleep 300 & echo $! > left; exit 0");
    let (said, _) = checkout.beside_it(&checkout.root);
    let left = std::fs::read_to_string(checkout.root.join("left")).unwrap();
    let stopped = Command::new("kill").arg(left.trim()).status().unwrap();
    assert!(stopped.success(), "the process it left had ended by itself");
    assert_eq!(said, "a 5\nb 4\nc 0\nmeasured 3 of 3");
}

#[test]
fn the_list_and_the_why_of_the_cache_name_a_page_as_one_of_many_results() {
    let checkout = Checkout::new();
    checkout.by_the_factory();
    for args in [&["cache", "list"][..], &["cache", "why", "longest lines"]] {
        let text = said(&checkout.run(FACTORY, args, &checkout.root));
        assert!(
            text.contains("page 0 of many small results, published"),
            "{text}"
        );
    }
}

#[test]
fn a_harness_that_writes_many_errors_or_dies_partway_holds_nothing_up() {
    let loud =
        Checkout::with_a_harness(&format!("head -c 1000000 /dev/zero >&2; {}", the_factory()));
    loud.by_the_factory();
    assert_eq!(loud.beside_it(&loud.root).1, "");
    let dies = Checkout::with_a_harness(&format!(
        "for ask in open read claim; do read -r line; printf '%s\\n' \"$line\"; done | {FACTORY} \"$@\"; echo it was stopped >&2"
    ));
    dies.by_the_factory();
    dies.source("b", "longer");
    let (said, errors) = dies.beside_it(&dies.root);
    assert_eq!(said, "a 5\nb 6\nc 0\nmeasured 1 of 3");
    assert!(errors.contains("it was stopped"), "{errors}");
}
