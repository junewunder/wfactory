#![allow(clippy::unwrap_used, clippy::panic)]

use wf::{Tracker, Unit};

use super::*;
use crate::arm::{CURRENT, MINIMAL, named};
use crate::intake::tests::{from_raw, raw_answer};
use crate::stack_gate;

const DESCRIPTION_GITHUB_TAKES: usize = 140;

fn here() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn chosen(targets: &[&str], why: &str) -> Result<Chosen, String> {
    chosen_by(here(), &json!({"targets": targets, "why": why}))
}

#[test]
fn off_is_the_default_half_takes_every_second_unit_and_no_other_word_is_read() {
    let taken = |value: Option<&str>| {
        let setting = ChosenTests::read(value).unwrap();
        (1..=4)
            .filter(|unit| setting.of(UnitId(*unit)) == CheckedBy::ChosenTests)
            .collect::<Vec<i64>>()
    };
    assert_eq!(taken(None), [0; 0]);
    assert_eq!(taken(Some(OFF)), [0; 0]);
    assert_eq!(taken(Some(HALF)), [2, 4]);
    assert_eq!(taken(Some(ALL)), [1, 2, 3, 4]);
    for other in ["", "on", "Half"] {
        let why = ChosenTests::read(Some(other)).unwrap_err();
        assert!(why.contains(SETTING) && why.contains(HALF), "{why}");
    }
}

#[test]
fn choosing_no_test_needs_a_reason_and_a_target_this_workspace_lacks_is_refused() {
    let silent = chosen(&[], " \n").unwrap_err();
    assert!(silent.contains("why this change needs no test"), "{silent}");
    assert!(chosen(&["-p lane --lib"], "").unwrap_err().contains("why"));
    let unknown = chosen(&["-p lane --test nope"], "it covers it").unwrap_err();
    assert!(unknown.contains("--test check_runs"), "{unknown}");
    assert_eq!(
        chosen(&[], "only the guide's\nwording").unwrap(),
        Chosen {
            targets: Vec::new(),
            why: String::from("only the guide's wording"),
            brought: Vec::new(),
            in_one_job: false,
            beside: Vec::new(),
        }
    );
    let twice = chosen(
        &[
            "-p wfactory --bin wfactory",
            "-p lane --test check_runs",
            "-p  lane --test check_runs",
        ],
        "they cover it",
    )
    .unwrap();
    let files: Vec<&str> = twice.targets.iter().map(|one| one.file.as_str()).collect();
    assert_eq!(
        files,
        [
            "crates/lane/tests/check_runs.rs",
            "crates/harness/src/main.rs"
        ]
    );
}

#[test]
fn a_pass_of_chosen_tests_is_never_taken_for_a_pass_of_the_whole_check() {
    let gate = Gate::of(
        &chosen(&["-p lane --lib"], "it covers it").unwrap(),
        &RedBase::Strict,
        &RunAs::default(),
    );
    let [Check::Run(but_tests), Check::Run(tests)] = &gate.checks[..] else {
        panic!("not the lints and the tests: {:?}", gate.checks);
    };
    for whole in [check(), stack_gate()] {
        for own in [but_tests, tests] {
            assert_ne!(
                own.name, whole.name,
                "the stack lander takes a pass by name and command, and lands a pull request alone on it"
            );
            assert_ne!(own.command, whole.command);
        }
    }
    assert_eq!(
        gate.command(),
        "cargo xtask quick && cargo xtask test -p lane --lib"
    );
    let no_test = Gate::of(
        &chosen(&[], "prose").unwrap(),
        &RedBase::Strict,
        &RunAs::default(),
    );
    assert_eq!(no_test.command(), "cargo xtask quick");
}

#[test]
fn the_status_says_what_passed_and_only_the_tests_are_compared_with_a_red_base() {
    let compare = RedBase::read(Some("compare")).unwrap();
    let chosen = chosen(&["-p lane --lib"], "it covers it").unwrap();
    let says = |red_base: &RedBase| {
        Gate::of(&chosen, red_base, &RunAs::default()).result_on_a_later_head()
    };
    assert_eq!(says(&RedBase::Strict), CHOSEN_PASSED);
    assert_eq!(says(&compare), CHOSEN_NO_NEW_FAILURES);
    for description in [CHOSEN_PASSED, CHOSEN_NO_NEW_FAILURES] {
        assert!(
            description.len() <= DESCRIPTION_GITHUB_TAKES && !description.contains('\''),
            "GitHub refuses a longer status and the script quotes it: {description}"
        );
    }
    let compared: Vec<bool> = chosen
        .checks(&compare, &RunAs::default())
        .iter()
        .map(|check| matches!(check, Check::Run(run) if run.red_at_base.is_some()))
        .collect();
    assert_eq!(compared, [false, true]);
}

#[test]
fn the_targets_run_in_one_job_where_xtask_takes_several_and_else_each_in_its_own() {
    let chosen = chosen(&["-p lane --lib", "-p wfactory --bin wfactory"], "both").unwrap();
    let commands = |in_one_job| {
        let chosen = Chosen {
            in_one_job,
            ..chosen.clone()
        };
        Gate::of(&chosen, &RedBase::Strict, &RunAs::default()).command()
    };
    assert_eq!(
        [true, false].map(commands),
        [
            "cargo xtask quick && cargo xtask test -p lane --lib -p wfactory --bin wfactory",
            "cargo xtask quick && cargo xtask test -p lane --lib && cargo xtask test -p wfactory --bin wfactory",
        ]
    );
    assert!(
        takes_several_targets(&here().join("../..")),
        "name in TAKES_SEVERAL_TARGETS the file that reads the targets of cargo xtask test, or every gate of this repository runs a job for each"
    );
    assert!(!takes_several_targets(here()));
}

#[test]
fn a_brought_test_runs_after_the_chosen_ones_and_not_twice_when_its_target_was_chosen() {
    let chosen = Chosen {
        brought: vec![String::from("-p wf --lib page_names::")],
        ..chosen(&["-p lane --lib"], "it covers it").unwrap()
    };
    assert_eq!(
        Gate::of(&chosen, &RedBase::Strict, &RunAs::default()).command(),
        "cargo xtask quick && cargo xtask test -p lane --lib && cargo xtask test -p wf --lib page_names::"
    );
    for told in [chosen.below("Done."), chosen.told_to_the_reviewer()] {
        assert!(told.contains("The harness added these"), "{told}");
        assert!(told.contains("`-p wf --lib page_names::`"), "{told}");
    }
    assert!(chosen.runs("-p lane --lib") && chosen.runs("-p lane --lib check::"));
    assert!(!chosen.runs("-p lane --library") && !chosen.runs("-p wf --lib page_names::"));
}

#[test]
fn the_tests_beside_wf_and_the_lane_are_one_check_that_a_session_is_offered_word_for_word() {
    let together = judged_elsewhere::beside_together();
    let chosen = Chosen {
        brought: vec![String::from("-p wf --lib page_names::")],
        beside: vec![together.clone()],
        ..chosen(&["-p lane --lib", "-p toy --test up"], "it covers it").unwrap()
    };
    let checks = chosen.checks(&RedBase::Strict, &RunAs::default());
    let commands: Vec<String> = Gate::of(&chosen, &RedBase::Strict, &RunAs::default())
        .command()
        .split(" && ")
        .map(String::from)
        .collect();
    assert_eq!(
        commands,
        [
            String::from("cargo xtask quick"),
            String::from("cargo xtask test -p lane --lib"),
            String::from("cargo xtask test -p wf --lib page_names::"),
            format!("cargo xtask test {together}"),
        ],
        "the target the session chose too runs only among the five"
    );
    assert_eq!(
        checks.last(),
        Some(&Check::Run(beside())),
        "a session's pass stands for the gate's only under the same name and command"
    );
    let told = chosen.below("Done.");
    for part in [
        "a file they judge: `-p wf --lib page_names::`.",
        "`-p toy --test up`",
        &format!("tends to break them: `{together}`."),
    ] {
        assert!(told.contains(part), "{part} is missing from: {told}");
    }
    let only_judging = Chosen {
        brought: vec![String::from("-p wfactory --test follow_ups")],
        beside: Vec::new(),
        ..chosen
    };
    let told = only_judging.below("Done.");
    assert!(
        told.contains("a file they judge: `-p wfactory --test follow_ups`.")
            && !told.contains("tends to break them"),
        "{told}"
    );
}

#[test]
fn a_session_that_chooses_is_offered_the_check_without_tests_and_no_rule_of_the_whole_one() {
    for name in [CURRENT, MINIMAL] {
        let arm = named(Some(name.to_owned())).unwrap();
        assert_eq!(arm.checked_by(CheckedBy::WholeCheck), arm);
        let choosing = arm.checked_by(CheckedBy::ChosenTests);
        assert_eq!(choosing.checks, [but_tests(), beside()]);
        assert!(!choosing.rules.text().contains(&check().name));
        for rule in RULES_OF_THE_WHOLE_CHECK {
            assert!(
                choosing.rules.iter().all(|kept| kept.id != rule),
                "{name} keeps {rule}"
            );
        }
    }
    let rules = named(None).unwrap().rules;
    for rule in RULES_OF_THE_WHOLE_CHECK {
        assert!(
            rules.iter().any(|one| one.id == rule),
            "{rule} is no ground rule: name in RULES_OF_THE_WHOLE_CHECK those that send a session to the whole check"
        );
    }
}

struct InATree {
    tree: tempfile::TempDir,
    unit: Unit,
}

impl InATree {
    fn gates(&self, session: &str, commit: &str) -> Option<String> {
        chosen_for(self.tree.path(), session, commit)
            .unwrap()
            .map(|chosen| chosen.why)
    }

    fn checked_by(by: CheckedBy) -> InATree {
        let tree = tempfile::tempdir().unwrap();
        let git = Command::new("git")
            .current_dir(tree.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(git.success());
        let mut issue = from_raw(&raw_answer(&[])).unwrap();
        issue.checked_by = by;
        let gathered = lane::gathered_dir(tree.path());
        std::fs::create_dir(&gathered).unwrap();
        std::fs::write(gathered.join(ASSIGNMENT), issue.to_json().unwrap()).unwrap();
        let state = tempfile::tempdir().unwrap();
        let id = wf::add_unit(state.path(), "Say hello", "", "issue").unwrap();
        let mut store =
            store::Store::open(&state.path().join(wf::DATABASE_FILE), uuid::Uuid::nil()).unwrap();
        let unit = Tracker::new(&mut store).show(UnitId(id)).unwrap().0;
        InATree { tree, unit }
    }

    fn calls(&self, submitter: Submitter, why: &str) -> Result<String, String> {
        self.calls_from("a session", submitter, why)
    }

    fn calls_from(&self, session: &str, submitter: Submitter, why: &str) -> Result<String, String> {
        let ToolFn::OnUnit(call) = tool().call else {
            panic!("{TOOL} must be given its unit");
        };
        call(
            &ToolScope {
                unit: &self.unit,
                attempt: 1,
                submitter,
                session,
                workspace: self.tree.path(),
                answers: &[],
            },
            &json!({"targets": [], "why": why}),
        )
    }
}

#[test]
fn the_last_choice_is_kept_and_neither_a_review_nor_a_unit_on_the_whole_check_makes_one() {
    let choosing = InATree::checked_by(CheckedBy::ChosenTests);
    assert!(choosing.calls(Submitter::Review, "prose").is_err());
    assert_eq!(choosing.gates("a session", "one"), None);
    for why in ["prose", "prose only"] {
        choosing.calls(Submitter::Session, why).unwrap();
    }
    assert!(choosing.calls(Submitter::Session, "").is_err());
    assert_eq!(
        choosing.gates("a session", "one").as_deref(),
        Some("prose only")
    );
    let whole = InATree::checked_by(CheckedBy::WholeCheck);
    let refused = whole.calls(Submitter::Session, "prose").unwrap_err();
    assert!(refused.contains("run_check with xtask_check"), "{refused}");
}

#[test]
fn a_choice_gates_only_the_first_commit_its_own_session_hands_in() {
    let tree = InATree::checked_by(CheckedBy::ChosenTests);
    let chooses = |session: &str, why: &str| {
        tree.calls_from(session, Submitter::Session, why).unwrap();
    };
    chooses("first", "prose");
    assert_eq!(tree.gates("second", "two"), None, "made by another session");
    assert_eq!(tree.gates("first", "one").as_deref(), Some("prose"));
    assert_eq!(
        tree.gates("second", "one").as_deref(),
        Some("prose"),
        "the files are those it was made for"
    );
    assert_eq!(tree.gates("second", "two"), None);
    assert_eq!(
        tree.gates("first", "two"),
        None,
        "an owner's session keeps its id from one round to the next"
    );
    chooses("first", "code too");
    assert_eq!(tree.gates("first", "two").as_deref(), Some("code too"));
}

#[test]
fn the_targets_known_to_be_in_the_gate_are_those_that_gated_this_very_commit() {
    let tree = InATree::checked_by(CheckedBy::ChosenTests);
    let path = tree.tree.path();
    let git = |args: &[&str]| {
        let identity = ["-c", "user.name=wf", "-c", "user.email=wf@localhost"];
        let ran = Command::new("git")
            .current_dir(path)
            .args(identity)
            .args(args)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    };
    git(&["commit", "-q", "--allow-empty", "-m", "one"]);
    let kept = Kept {
        session: String::from("first"),
        gated: None,
        chosen: chosen(&["-p lane --lib"], "it covers it").unwrap(),
    };
    keep(path, &kept).unwrap();
    assert_eq!(gated_here(path), [""; 0]);
    tree.gates("first", &git(&["rev-parse", "HEAD"]));
    assert_eq!(gated_here(path), ["-p lane --lib"]);
    git(&["commit", "-q", "--allow-empty", "-m", "two"]);
    assert_eq!(gated_here(path), [""; 0]);
}
