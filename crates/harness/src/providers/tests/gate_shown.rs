use super::*;

const DECLARED: &str = "crates/a/tests/it.rs";
const GHOST: &str = "crates/a/tests/more/ghost.rs";
const TEST: &str = "#[test]\nfn works() { assert!(true); }\n";
const RAN: &str = "     Built from crates/a/tests/it.rs: tests/it.rs (/t/it-1)
     Built from crates/b/tests/ghost.rs: tests/ghost.rs (/t/ghost-1)
     Running tests/it.rs (/t/it-1)
test works ... ok
     Running tests/ghost.rs (/t/ghost-1)
test works ... ok
test ghost::works ... ok
";
const NOTHING_KNOWN: &str = "Nothing is known about the tests the change adds: ";

fn writes_tests() -> SessionPlan {
    SessionPlan {
        writes: [
            (DECLARED, TEST),
            (GHOST, TEST),
            ("crates/b/tests/ghost.rs", ""),
        ]
        .map(|(file, content)| (file.to_owned(), content.to_owned()))
        .to_vec(),
        ..wrote()
    }
}

fn told_after(factory: &Factory) -> (String, String) {
    let readings = Readings::default();
    factory.session(writes_tests()).session(SessionPlan {
        reads_what_its_prompt_names: Some(readings.clone()),
        ..passes()
    });
    factory.work_until_it_opens();
    let starts = factory.harness.os.starts();
    let review = starts
        .iter()
        .filter(|spec| spec.command[0] == "claude")
        .nth(1)
        .unwrap();
    let read = readings.lock().unwrap();
    let given = read
        .iter()
        .find(|one| one.path.ends_with(crate::gate_shown::GATHERED))
        .expect("the review ask names what the gate showed");
    (given.content.clone(), support::prompt_of(review))
}

fn gate_prints(factory: &Factory, output: &'static str) {
    factory.harness.check_does(GATE, move |spec| {
        std::fs::write(&spec.output, output).unwrap();
        vec![exited(0)]
    });
}

#[test]
fn a_reviewer_is_told_that_the_check_passed_and_which_new_tests_ran_in_it() {
    let factory = Factory::new(&[], None);
    gate_prints(&factory, RAN);
    let (told, prompt) = told_after(&factory);
    for line in [
        "The full check passed on it.\n- `cargo xtask check`: passed, as job ",
        "\n- crates/a/tests/it.rs: works: ran and passed\n",
        "\n- crates/a/tests/more/ghost.rs: works: not in the output (",
    ] {
        assert!(told.contains(line), "{line} is missing from:\n{told}");
    }
    assert!(!told.contains("already red"), "{told}");
    assert!(
        prompt.contains("gate-result.txt says what the gate ran on the commit it names"),
        "{prompt}"
    );
}

#[test]
fn an_output_that_is_gone_cut_or_names_no_files_tells_nothing_and_the_review_goes_on() {
    for (does, why) in [
        (
            None,
            "cannot be read: No such file or directory (os error 2)",
        ),
        (
            Some("     Running tests/it.rs (/t/it-1)\ntest works ... ok\n"),
            "the output does not say which file each test program is built from",
        ),
        (
            Some(
                "wf took 90 bytes out of the start of this output at 2026-12-01T00:00:00Z, and its last 4000 bytes follow\ntest works ... ok\n",
            ),
            "was cut to its end",
        ),
    ] {
        let factory = Factory::new(&[], None);
        factory.harness.check_does(GATE, move |spec| {
            match does {
                Some(output) => std::fs::write(&spec.output, output).unwrap(),
                None => drop(std::fs::remove_file(&spec.output)),
            }
            vec![exited(0)]
        });
        let (told, _) = told_after(&factory);
        assert!(told.contains("The full check passed on it."), "{told}");
        assert!(told.contains(NOTHING_KNOWN) && told.contains(why), "{told}");
        assert!(!told.contains("ran and passed"), "{told}");
    }
}

#[test]
fn a_reviewer_is_told_that_the_base_was_already_red() {
    let factory = Factory::new(&[], None);
    RED_BASE.set(RedBase::read(Some("compare")).unwrap());
    factory.harness.check_does(GATE, |spec| {
        let output = format!("{RAN}failed test: crates/b/tests/ghost.rs: old\n");
        std::fs::write(&spec.output, output).unwrap();
        vec![exited(1)]
    });
    let (told, _) = told_after(&factory);
    RED_BASE.set(RedBase::Strict);
    for line in [
        "The full check fails on it, and the gate let it through.\n- `cargo xtask check`: failed, as job ",
        "The base was already red:\n- the check xtask_check fails at the base ",
        "the change adds no failure to crates/b/tests/ghost.rs: old",
        "crates/a/tests/it.rs: works: ran and passed",
    ] {
        assert!(told.contains(line), "{line} is missing from:\n{told}");
    }
}
