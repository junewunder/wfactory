#![allow(clippy::unwrap_used)]

use super::*;
use crate::red_base::RedBase;

struct Base {
    tree: tempfile::TempDir,
}

impl Base {
    fn whose_cargo(script: &str) -> Base {
        let tree = tempfile::tempdir().unwrap();
        let cargo = tree.path().join("cargo");
        os::write_program(&cargo, format!("#!/bin/sh\n{script}")).unwrap();
        Base { tree }
    }

    fn runs(&self, command: &[String]) -> (Option<i32>, String) {
        let path = std::env::var("PATH").unwrap();
        let ran = Command::new(&command[0])
            .args(&command[1..])
            .current_dir(self.tree.path())
            .env("TMPDIR", self.tree.path())
            .env("PATH", format!("{}:{path}", self.tree.path().display()))
            .output()
            .unwrap();
        (
            ran.status.code(),
            String::from_utf8_lossy(&ran.stdout).into_owned(),
        )
    }
}

fn targets(target: &str) -> Vec<String> {
    let mut command = run_as().a_target;
    command.extend(target.split_whitespace().map(String::from));
    command
}

#[test]
fn an_older_check_ends_where_its_tests_would_begin() {
    let base = Base::whose_cargo(
        "[ \"$*\" = 'xtask check' ] || exit 9\necho 'xtask check: cargo clippy'\necho 'xtask check: tests'\nexec sleep 600",
    );
    let (code, said) = base.runs(&run_as().but_tests.command);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("The tests did not run"), "{said}");
}

#[test]
fn an_older_check_that_fails_before_its_tests_fails_as_it_did() {
    for failed in [1, 75] {
        let base = Base::whose_cargo(&format!(
            "echo 'xtask check: cargo clippy'\necho 'Error: made up' >&2\nexit {failed}"
        ));
        let (code, said) = base.runs(&run_as().but_tests.command);
        assert_eq!(code, Some(failed), "{said}");
        assert!(said.ends_with("Error: made up\n"), "{said}");
    }
}

#[test]
fn a_target_an_older_base_fails_is_named_as_the_compared_ones_are() {
    let base = Base::whose_cargo(
        "[ \"$*\" = 'test --locked -p one --test two' ] || exit 9\necho 'test greets ... ok'\necho 'test shouts ... FAILED'\nexit 101",
    );
    let (code, said) = base.runs(&targets("-p one --test two"));
    assert_eq!(code, Some(101), "{said}");
    let RedBase::Compare(names) = RedBase::read(Some("compare")).unwrap() else {
        unreachable!("compare holds a pattern");
    };
    assert_eq!(
        names.named_in(said.as_bytes()).unwrap(),
        ["-p one --test two: shouts"]
    );
    let passes = Base::whose_cargo("exit 0");
    assert_eq!(passes.runs(&targets("-p one --lib")).0, Some(0));
}

#[test]
fn this_repositorys_gate_runs_chosen_tests_itself_and_a_base_with_no_gate_does_not() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let verbs = std::fs::read_to_string(here.join("../..").join(VERBS)).unwrap();
    assert!(
        verbs.contains(VERB_WITHOUT_THE_TESTS),
        "Name the verb that runs the lints and Clippy alone in VERB_WITHOUT_THE_TESTS, or a trial takes this repository for an older one"
    );
    let tree = tempfile::tempdir().unwrap();
    assert_eq!(runs_chosen_tests(tree.path(), "HEAD"), Ok(false));
}
