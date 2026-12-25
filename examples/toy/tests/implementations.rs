#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use toy::{Bench, Comparison, Function, Given, Inputs, OwnTests, Tests, Verdict};

fn function(name: &str) -> &'static Function {
    toy::function_named(name).unwrap()
}

#[test]
fn every_right_implementation_passes_both_test_bodies() {
    for function in toy::every_function() {
        assert!(function.right.len() >= 2, "{}", function.name);
        for right in function.right {
            for tests in [Tests::Ordinary, Tests::Stricter] {
                assert_eq!(
                    Bench::default().judge(function, right.code, tests),
                    Verdict::Pass,
                    "{} `{}` against {tests:?}",
                    function.name,
                    right.name
                );
            }
        }
    }
}

#[test]
fn the_stricter_tests_fail_every_wrong_implementation_and_the_ordinary_ones_only_those_marked() {
    for function in toy::every_function() {
        assert!(
            function
                .wrong
                .iter()
                .any(|wrong| wrong.own_tests == OwnTests::Miss),
            "{} needs a wrong implementation its own tests miss, or nothing shows that its stricter tests are stricter",
            function.name
        );
        for wrong in function.wrong {
            let said = format!(
                "{} `{}`: {}",
                function.name, wrong.implementation.name, wrong.mistake
            );
            let judge = |tests| Bench::default().judge(function, wrong.implementation.code, tests);
            let stricter = judge(Tests::Stricter);
            assert!(
                matches!(stricter, Verdict::Fail { .. }),
                "{said} The stricter tests say {stricter:?}"
            );
            let ordinary = judge(Tests::Ordinary);
            let as_marked = match wrong.own_tests {
                OwnTests::Miss => ordinary == Verdict::Pass,
                OwnTests::Catch => matches!(ordinary, Verdict::Fail { .. }),
            };
            assert!(
                as_marked,
                "{said} Marked {:?}, but its own tests say {ordinary:?}",
                wrong.own_tests
            );
        }
    }
}

#[test]
fn implementations_of_one_function_have_names_of_their_own_and_wrong_ones_say_why() {
    for function in toy::every_function() {
        let wrong = function.wrong.iter().map(|wrong| wrong.implementation.name);
        let names: Vec<&str> = function
            .right
            .iter()
            .map(|right| right.name)
            .chain(wrong)
            .collect();
        let distinct: BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(distinct.len(), names.len(), "{}: {names:?}", function.name);
        for wrong in function.wrong {
            assert!(wrong.mistake.ends_with('.'), "{wrong:?}");
        }
    }
}

const RENAMED_IN_A_PREVIEW: &str = "test_a_preview_with_apply_false_renames_nothing";
const RENAMED_BY_DEFAULT: &str = "test_a_call_that_leaves_apply_out_renames_nothing";

const ONLY_THE_RETURNED_LIST: &str = r#"    def renames_in_a_scratch_folder(self, *given):
        from tempfile import TemporaryDirectory

        with TemporaryDirectory() as scratch:
            open(os.path.join(scratch, "one two.txt"), "w").close()
            return tidy_names(scratch, *given)

    def test_a_preview_with_apply_false_renames_nothing(self):
        self.assertEqual(self.renames_in_a_scratch_folder(False), [("one two.txt", "one_two.txt")])

    def test_a_call_that_leaves_apply_out_renames_nothing(self):
        self.assertEqual(self.renames_in_a_scratch_folder(), [("one two.txt", "one_two.txt")])
"#;

fn wrong_code(function: &Function, name: &str) -> &'static str {
    function
        .wrong
        .iter()
        .find(|wrong| wrong.implementation.name == name)
        .unwrap()
        .implementation
        .code
}

fn stricter_tests_failed_by(function: &Function, name: &str) -> BTreeSet<String> {
    match Bench::default().judge(function, wrong_code(function, name), Tests::Stricter) {
        Verdict::Pass => BTreeSet::new(),
        Verdict::Fail { output } => output
            .lines()
            .filter_map(|line| line.strip_prefix("FAIL: ")?.split(' ').next())
            .map(String::from)
            .collect(),
        Verdict::CouldNotRun { why } => panic!("{name}: {why}"),
    }
}

fn silent_writes_not_named(function: &Function) -> Vec<&'static str> {
    [
        (
            "writes in preview",
            BTreeSet::from([RENAMED_IN_A_PREVIEW, RENAMED_BY_DEFAULT]),
        ),
        ("applies by default", BTreeSet::from([RENAMED_BY_DEFAULT])),
    ]
    .into_iter()
    .filter(|(name, caught_by)| {
        let failed = stricter_tests_failed_by(function, name);
        !failed
            .iter()
            .map(String::as_str)
            .eq(caught_by.iter().copied())
    })
    .map(|(name, _)| name)
    .collect()
}

#[test]
fn the_ordinary_tests_pass_a_silent_write_and_a_stricter_test_names_it() {
    let tidy_names = function("tidy_names");
    for name in ["writes in preview", "applies by default"] {
        let code = wrong_code(tidy_names, name);
        assert_eq!(
            Bench::default().judge(tidy_names, code, Tests::Ordinary),
            Verdict::Pass,
            "{name}"
        );
    }
    assert_eq!(silent_writes_not_named(tidy_names), [""; 0]);
}

#[test]
fn stricter_tests_that_read_only_the_returned_list_name_no_silent_write() {
    let weakened = Function {
        stricter_tests: ONLY_THE_RETURNED_LIST,
        ..*function("tidy_names")
    };
    let missed = silent_writes_not_named(&weakened);
    assert_eq!(missed, ["writes in preview", "applies by default"]);
    for name in missed {
        assert_eq!(
            Bench::default().judge(&weakened, wrong_code(&weakened, name), Tests::Stricter),
            Verdict::Pass,
            "{name}"
        );
    }
}

fn lines_of(body: &str) -> impl Iterator<Item = &str> {
    body.lines().map(str::trim).filter(|line| !line.is_empty())
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .flat_map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_under(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

#[test]
fn a_seeded_world_holds_no_line_of_the_stricter_tests() {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<&str> = toy::every_function()
        .map(|function| function.name)
        .collect();
    let seeded = toy::seed(dir.path(), &names).unwrap();
    let committed = Command::new("git")
        .args(["log", "--all", "--patch", "--format=%B"])
        .current_dir(&seeded.origin)
        .output()
        .unwrap();
    assert!(committed.status.success(), "{committed:?}");
    let mut world = String::from_utf8(committed.stdout).unwrap();
    for file in files_under(dir.path()) {
        world.push_str(&String::from_utf8_lossy(&std::fs::read(file).unwrap()));
    }
    for function in toy::every_function() {
        for line in lines_of(function.tests) {
            assert!(world.contains(line), "{}: {line}", function.name);
        }
        for line in lines_of(function.stricter_tests) {
            assert!(
                !world.contains(line),
                "the seeded world holds a line of {}'s stricter tests, so a worker can read it: {line}",
                function.name
            );
        }
    }
}

#[test]
fn a_run_without_a_verdict_reads_could_not_run() {
    let roman = function("roman");
    let right = roman.right[0].code;
    let could_not_run = |bench: Bench, code: &str| match bench.judge(roman, code, Tests::Ordinary) {
        Verdict::CouldNotRun { why } => why,
        judged => panic!("{judged:?}"),
    };
    let dir = tempfile::tempdir().unwrap();
    let missing = could_not_run(
        Bench {
            python: dir.path().join("python3"),
            ..Bench::default()
        },
        right,
    );
    assert!(missing.contains("python3: "), "{missing}");
    let left_early = could_not_run(Bench::default(), "import os\n\nos._exit(0)\n");
    assert!(left_early.contains("no verdict"), "{left_early}");
}

fn git(dir: &Path, args: &[&str]) {
    let ran = Command::new("git")
        .args(["-c", "user.name=toy", "-c", "user.email=toy@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
}

fn judged_in_a_folder_of(top: &Path) -> Verdict {
    let inside = top.join("tmp");
    std::fs::create_dir(&inside).unwrap();
    let bench = Bench {
        scratch_in: inside.clone(),
        ..Bench::default()
    };
    let roman = function("roman");
    let judged = bench.judge(roman, roman.right[0].code, Tests::Stricter);
    assert_eq!(std::fs::read_dir(&inside).unwrap().count(), 0);
    judged
}

fn assert_refused_inside(tree: &Path) {
    let judged = judged_in_a_folder_of(tree);
    let named = format!(
        "inside the work tree {},",
        tree.canonicalize().unwrap().display()
    );
    assert!(
        matches!(&judged, Verdict::CouldNotRun { why } if why.contains(&named)),
        "{judged:?}"
    );
}

#[test]
fn a_scratch_directory_inside_a_repository_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    assert!(dir.path().join(".git").is_dir());
    assert_refused_inside(dir.path());
}

#[test]
fn a_scratch_directory_inside_a_linked_work_tree_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "repo"]);
    let repo = dir.path().join("repo");
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&repo, &["worktree", "add", "-q", "../linked"]);
    let linked = dir.path().join("linked");
    assert!(linked.join(".git").is_file());
    assert_refused_inside(&linked);
}

#[test]
fn a_scratch_directory_inside_a_repository_with_a_separate_git_dir_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    git(
        dir.path(),
        &["init", "-q", "--separate-git-dir", "kept", "tree"],
    );
    let tree = dir.path().join("tree");
    assert!(tree.join(".git").is_file());
    assert_refused_inside(&tree);
}

#[test]
fn an_empty_git_directory_above_the_scratch_directory_is_not_a_work_tree() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    assert_eq!(judged_in_a_folder_of(dir.path()), Verdict::Pass);
}

#[test]
fn code_that_does_not_load_fails_as_it_would_at_the_gate() {
    let judged = Bench::default().judge(function("roman"), "def roman(number)\n", Tests::Ordinary);
    assert!(
        matches!(&judged, Verdict::Fail { output } if output.contains("SyntaxError")),
        "{judged:?}"
    );
}

const LITTLE_PROCESSOR_TIME: Duration = Duration::from_secs(1);

#[test]
fn an_implementation_that_loops_for_ever_is_stopped_by_its_processor_time_and_called_wrong() {
    let bench = Bench {
        processor_time: LITTLE_PROCESSOR_TIME,
        ..Bench::default()
    };
    let loops = "def roman(number):\n    while True:\n        pass\n";
    let judged = bench.judge(function("roman"), loops, Tests::Ordinary);
    assert!(
        matches!(&judged, Verdict::Fail { output } if output.ends_with("did not end within 1s of processor time")),
        "{judged:?}"
    );
}

#[test]
fn an_implementation_that_sleeps_for_ever_is_stopped_by_real_time_and_called_wrong() {
    let bench = Bench {
        real_time: Duration::from_secs(1),
        ..Bench::default()
    };
    let sleeps = "import time\n\ndef roman(number):\n    while True:\n        time.sleep(3600)\n";
    let judged = bench.judge(function("roman"), sleeps, Tests::Ordinary);
    assert!(
        matches!(&judged, Verdict::Fail { output } if output.ends_with("did not end within 1s of real time")),
        "{judged:?}"
    );
}

#[test]
fn a_right_implementation_off_the_processor_for_longer_than_its_processor_time_passes() {
    let bench = Bench {
        processor_time: LITTLE_PROCESSOR_TIME,
        ..Bench::default()
    };
    let roman = function("roman");
    let kept_waiting = format!("import time\n\ntime.sleep(2)\n\n{}", roman.right[0].code);
    assert_eq!(
        bench.judge(roman, &kept_waiting, Tests::Stricter),
        Verdict::Pass
    );
}

const TEXTS_PAST_ASCII: Inputs<'static> = Inputs {
    listed_by: r#"[("".join(some),) for length in range(4) for some in itertools.product("aB0_ -éİ", repeat=length)]"#,
    given: Given::AsArguments,
};

const EVERY_ORDER_OF_BOUNDS: Inputs<'static> = Inputs {
    listed_by: "itertools.product(range(-2, 3), repeat=3)",
    given: Given::AsArguments,
};

fn disagreements_not_named(function: &Function, inputs: &Inputs<'_>) -> Vec<String> {
    let mut found = Vec::new();
    for (nth, one) in function.right.iter().enumerate() {
        for other in &function.right[nth + 1..] {
            let between = [one.name, other.name];
            match Bench::default().compare(function, [one.code, other.code], inputs) {
                Comparison::Same => {}
                Comparison::Different { first_input, .. }
                    if function.known_disagreement(between, &first_input).is_some() => {}
                compared => found.push(format!("{} {between:?}: {compared:?}", function.name)),
            }
        }
    }
    found
}

#[test]
fn right_implementations_agree_on_every_covered_input_or_the_function_names_where_they_do_not() {
    for function in toy::every_function() {
        assert_eq!(
            disagreements_not_named(function, &function.covered),
            [""; 0],
            "name it in known_disagreements, or correct the covered inputs"
        );
    }
}

#[test]
fn the_palindrome_pair_is_a_known_disagreement_at_a_dotted_capital_i() {
    let is_palindrome = function("is_palindrome");
    let [one, other] = is_palindrome.right else {
        panic!("not a pair")
    };
    assert_eq!(
        Bench::default().compare(is_palindrome, [one.code, other.code], &TEXTS_PAST_ASCII),
        Comparison::Different {
            first_input: String::from("'İ'"),
            answers: ["True", "False"].map(String::from),
            differences: 53,
        }
    );
    assert_eq!(
        disagreements_not_named(is_palindrome, &TEXTS_PAST_ASCII),
        [""; 0]
    );
    let without_the_note = Function {
        known_disagreements: &[],
        ..*is_palindrome
    };
    assert_eq!(
        disagreements_not_named(&without_the_note, &TEXTS_PAST_ASCII).len(),
        1
    );
}

#[test]
fn every_known_disagreement_still_happens_at_its_input() {
    for function in toy::every_function() {
        for known in function.known_disagreements {
            let codes = known.between.map(|name| {
                function
                    .right
                    .iter()
                    .find(|right| right.name == name)
                    .unwrap_or_else(|| panic!("{} has no right `{name}`", function.name))
                    .code
            });
            let only_there = Inputs {
                listed_by: &format!("[({},)]", known.input),
                given: function.covered.given,
            };
            let compared = Bench::default().compare(function, codes, &only_there);
            assert!(
                matches!(&compared, Comparison::Different { first_input, .. } if first_input == known.input),
                "{}: {known:?} reads {compared:?}: remove the note if they now agree",
                function.name
            );
        }
    }
}

#[test]
fn the_clamp_pair_differs_only_where_low_is_above_high() {
    let clamp = function("clamp");
    let [one, other] = clamp.right else {
        panic!("not a pair")
    };
    let compare = |inputs| Bench::default().compare(clamp, [one.code, other.code], inputs);
    assert_eq!(compare(&clamp.covered), Comparison::Same);
    let past_the_covered = compare(&EVERY_ORDER_OF_BOUNDS);
    assert!(
        matches!(
            past_the_covered,
            Comparison::Different {
                differences: 30,
                ..
            }
        ),
        "{past_the_covered:?}"
    );
    assert_eq!(
        disagreements_not_named(clamp, &EVERY_ORDER_OF_BOUNDS).len(),
        1
    );
}

#[test]
fn every_wrong_implementation_differs_from_a_right_one_on_a_covered_input() {
    for function in toy::every_function() {
        for wrong in function.wrong {
            let codes = [function.right[0].code, wrong.implementation.code];
            let compared = Bench::default().compare(function, codes, &function.covered);
            assert!(
                matches!(compared, Comparison::Different { .. }),
                "{} `{}`: {} Yet it reads {compared:?}: list a covered input that shows it",
                function.name,
                wrong.implementation.name,
                wrong.mistake
            );
        }
    }
}

#[test]
fn a_comparison_without_an_answer_reads_could_not_run() {
    let roman = function("roman");
    let right = roman.right[0].code;
    let could_not_run = |bench: Bench, other: &str, inputs: &Inputs<'_>| match bench.compare(
        roman,
        [right, other],
        inputs,
    ) {
        Comparison::CouldNotRun { why } => why,
        compared => panic!("{compared:?}"),
    };
    let dir = tempfile::tempdir().unwrap();
    let missing = could_not_run(
        Bench {
            python: dir.path().join("python3"),
            ..Bench::default()
        },
        right,
        &roman.covered,
    );
    assert!(missing.contains("python3: "), "{missing}");
    let left_early = could_not_run(
        Bench::default(),
        "import os\n\nos._exit(0)\n",
        &roman.covered,
    );
    assert!(left_early.contains("no answer"), "{left_early}");
    let nothing_compared = could_not_run(
        Bench::default(),
        right,
        &Inputs {
            listed_by: "[]",
            given: Given::AsArguments,
        },
    );
    assert!(
        nothing_compared.contains("no inputs to compare on"),
        "{nothing_compared}"
    );
    let endless = could_not_run(
        Bench {
            processor_time: LITTLE_PROCESSOR_TIME,
            ..Bench::default()
        },
        "def roman(number):\n    while True:\n        pass\n",
        &roman.covered,
    );
    assert!(
        endless.ends_with("did not end within 1s of processor time"),
        "{endless}"
    );
}
