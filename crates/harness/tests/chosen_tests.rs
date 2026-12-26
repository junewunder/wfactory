#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use rusqlite::Connection;
use serde_json::{Value, json};
use support::chooses_tests::{Factory, LEFT_OUT};
use support::{EDITED, answers, succeeds};

#[test]
fn a_change_that_fails_a_test_its_session_left_out_comes_back_with_its_name_and_lands_repaired() {
    let factory = Factory::whose_sessions(&format!(
        r#"if grep -q 'choose quiet too' "$WF_PROMPT_FILE"; then
  chooses '{{"targets":["-p greets --test loud","-p greets --test quiet"],"why":"it can break both"}}'
elif grep -q 'What the pull request needs' "$WF_PROMPT_FILE"; then
  echo HELLO > {EDITED}
  runs_check {RUNS_THEM_TOGETHER}
  chooses '{{"targets":["-p greets --test loud"],"why":"it is the one that failed"}}'
else
  echo hello > {EDITED}
  chooses '{{"targets":["-p greets --test quiet"],"why":"the greeting is quiet"}}'
fi"#
    ));
    let github = &factory.github;
    factory.works();
    assert_eq!(factory.checks(), [QUICK, QUIET]);
    let body = github.pull_request_body();
    for shown in [
        "`-p greets --test quiet`",
        "in the worker's words: the greeting is quiet",
        "`cargo xtask quick && cargo xtask test -p greets --test quiet` passed on",
    ] {
        assert!(body.contains(shown), "{shown} is missing from:\n{body}");
    }
    assert!(!body.contains("`cargo xtask check` passed"), "{body}");

    factory.merge_check();
    assert_eq!(github.greeting_on_main(), None, "a red change landed");
    std::fs::remove_file(github.world.at("calls")).unwrap();
    github.world.next_review_finds("choose quiet too");
    factory.works();
    let prompts = factory.prompts_of("work");
    assert!(prompts[1].contains(LEFT_OUT), "{}", prompts[1]);
    assert_eq!(
        factory.checks(),
        [QUICK, LOUD, QUIET],
        "a repair is checked with what its own session chose, a pass on the same files is not run again, and no session is offered a check this xtask cannot run"
    );
    let reviews = factory.prompts_of("review");
    let [first, of_the_repair, again] = &reviews[..] else {
        panic!("one review of the change, and one of its repair with each choice: {reviews:?}");
    };
    assert!(
        first.contains("It chose `-p greets --test quiet`"),
        "{first}"
    );
    assert!(
        of_the_repair.contains("It chose `-p greets --test loud`")
            && !of_the_repair.contains("--test quiet"),
        "the repair's reviewer is told what gated the repair: {of_the_repair}"
    );
    assert!(
        again.contains("It chose `-p greets --test loud`, `-p greets --test quiet`"),
        "{again}"
    );

    factory.merge_check();
    succeeds(factory.runs(&["lane", "--name", "t", "--until-empty"]));
    assert_eq!(github.greeting_on_main().as_deref(), Some("HELLO\n"));
    let checks = factory.checks();
    assert!(
        checks.iter().all(|check| check != "xtask check"),
        "{checks:?}"
    );
    assert_eq!(
        checks.last().map(String::as_str),
        Some("--locked xtask check"),
        "the merge check still runs everything"
    );
    let way = &factory.logged("handover.way")[0];
    assert_eq!(
        (&way["unit"], &way["checked_by"]),
        (&json!(1), &json!("chosen_tests"))
    );

    let report = answers(factory.runs(&["--json", "handed-over"]));
    let chosen = &report["sides"][1];
    assert_eq!(chosen["checked_by"], "chosen_tests", "{report:#}");
    assert_eq!(chosen["landed"], 1, "{report:#}");
    assert_eq!(chosen["sent_back_on_a_test_left_out"], 1, "{report:#}");
}

#[test]
fn a_session_that_ran_no_test_and_says_nothing_is_asked_again_and_one_that_says_why_goes_on() {
    let factory = Factory::whose_sessions(&format!(
        r#"if [ -f {EDITED} ]; then
  chooses '{{"targets":[],"why":"only the wording of a guide"}}'
else
  echo HELLO > {EDITED}
fi"#
    ));
    factory.works();
    let prompts = factory.prompts_of("work");
    assert_eq!(prompts.len(), 2, "asked once more, and then not again");
    assert!(prompts[0].contains("call choose_tests"), "{}", prompts[0]);
    assert!(!prompts[0].contains("was not checked"), "{}", prompts[0]);
    assert!(
        prompts[1].contains("did not say which tests it needs"),
        "{}",
        prompts[1]
    );
    assert_eq!(factory.checks(), ["xtask quick"]);
    let body = factory.github.pull_request_body();
    assert!(body.contains("only the wording of a guide"), "{body}");
    let said: Vec<Value> = factory
        .logged("handover.chosen")
        .iter()
        .map(|event| event["said_which"].clone())
        .collect();
    assert_eq!(
        said.iter().filter(|which| **which == json!(false)).count(),
        1
    );
}

#[test]
fn a_later_session_that_changes_the_files_and_stays_silent_is_not_checked_with_an_earlier_choice() {
    let factory = Factory::whose_sessions(&format!(
        r#"if grep -q 'did not say which tests it needs' "$WF_PROMPT_FILE"; then
  chooses '{{"targets":["-p greets --test loud"],"why":"the greeting is loud now"}}'
elif [ -f {EDITED} ]; then
  echo HELLO > {EDITED}
else
  echo hello > {EDITED}
  chooses '{{"targets":[],"why":"only the wording of a guide"}}'
fi"#
    ));
    factory
        .github
        .world
        .next_review_finds("the greeting must be loud");
    factory.works();
    let prompts = factory.prompts_of("work");
    assert_eq!(prompts.len(), 3, "the silent session is followed by one");
    assert!(
        prompts[2].contains("did not say which tests it needs"),
        "{}",
        prompts[2]
    );
    assert_eq!(
        factory.checks(),
        [
            "xtask quick",
            "xtask quick",
            "xtask test -p greets --test loud"
        ],
        "nothing is checked for the session that chose nothing"
    );
    let body = factory.github.pull_request_body();
    assert!(body.contains("the greeting is loud now"), "{body}");
    assert!(!body.contains("only the wording of a guide"), "{body}");
}

#[test]
fn a_new_test_file_chosen_beside_a_test_the_base_fails_too_does_not_make_that_failure_the_units() {
    let factory = Factory::whose_tests_and_sessions(
        r#"*"--test quiet"*) echo 'failed test: tests/quiet.rs: whispers'; exit 1 ;;"#,
        &format!(
            r#"echo HELLO > {EDITED}
chooses '{{"targets":["-p greets --test new","-p greets --test quiet"],"why":"one is new"}}'"#
        ),
    );
    factory.xtask_takes_several_targets();
    let mut lane = factory.runs(&["lane", "--name", "t", "--once"]);
    lane.env("WFACTORY_RED_BASE", "compare");
    succeeds(lane);
    assert_eq!(
        factory.prompts_of("work").len(),
        1,
        "the base fails that test too, so nothing is sent back"
    );
    assert_eq!(
        factory.checks(),
        [
            "xtask quick",
            "xtask test -p greets --test new -p greets --test quiet",
            "xtask test -p greets --test new -p greets --test quiet",
        ],
        "one job runs both, and one at the base"
    );
    let body = factory.github.pull_request_body();
    assert!(body.contains("one is new"), "{body}");
}

#[test]
fn a_readme_command_without_its_entry_is_sent_back_by_the_readmes_own_test_that_nobody_chose() {
    const ENTRIES: &str = "examples/toy/tests/readme.rs";
    const SAYS: &str = "README.md has a command this test has no entry for: toy greet";
    let factory = Factory::whose_tests_and_sessions(
        &format!(
            r#"*"--test quiet") exit 0 ;;
  *"--test readme")
    if grep -qs 'toy greet' {ENTRIES}; then exit 0; fi
    echo '{SAYS}'; echo 'failed test: {ENTRIES}: every_command'; exit 1 ;;"#
        ),
        &format!(
            r#"echo HELLO > {EDITED}
if grep -q '{SAYS}' "$WF_PROMPT_FILE"; then
  mkdir -p examples/toy/tests
  echo '// toy greet' > {ENTRIES}
else
  echo 'toy greet' >> README.md
fi
chooses '{{"targets":["-p greets --test quiet"],"why":"the greeting is quiet"}}'"#
        ),
    );
    factory.works();
    let prompts = factory.prompts_of("work");
    assert_eq!(prompts.len(), 2, "sent back once: {prompts:?}");
    assert!(prompts[1].contains(SAYS), "{}", prompts[1]);
    let each_round = [
        "xtask quick",
        "xtask test -p greets --test quiet",
        "xtask test -p toy --test readme",
    ];
    assert_eq!(
        factory.checks(),
        [each_round, each_round].concat(),
        "the tests of packages this tree lacks are left out"
    );
    let body = factory.github.pull_request_body();
    assert!(
        body.contains("a file they judge: `-p toy --test readme`."),
        "{body}"
    );
}

#[test]
fn a_repair_is_told_the_failure_itself_when_50_kb_were_printed_after_it() {
    let failure = "error: greets quietly";
    let factory = Factory::whose_tests_and_sessions(
        &format!(
            r#"*"--test loud") if ! grep -q HELLO {EDITED}; then
    echo '{failure}'
    echo ' --> src/lib.rs:3:18'
    echo
    yes 'and more' | head -n 6000
    exit 1
  fi ;;"#
        ),
        &format!(
            r#"if [ -f {EDITED} ]; then echo HELLO > {EDITED}; else echo hello > {EDITED}; fi
chooses '{{"targets":["-p greets --test loud"],"why":"the greeting is loud"}}'"#
        ),
    );
    factory.works();
    let prompts = factory.prompts_of("work");
    let [_, repair] = &prompts[..] else {
        panic!("one session and its repair: {prompts:?}");
    };
    assert!(
        repair.contains(&format!("{failure} at src/lib.rs:3")) && repair.contains("and more"),
        "{repair}"
    );
}

const BESIDE: [&str; 5] = [
    "-p toy --test up",
    "-p tool-factory --test take",
    "-p tool-factory --test owner",
    "-p wfactory --test follow_ups",
    "-p test-factory --test own_runner",
];

const CALLS_FOR_GUIDES: &str = "guides-and-their-text-called-for";
const TELLS_THE_REVIEW: &str = "guides-the-review-is-told-of";
const RUNS_THEM_TOGETHER: &str = "tests_beside_wf_and_lane";
const TAKES_SEVERAL: (&str, &str) = ("xtask/src/test_run/targets.rs", "pub struct Targets;\n");
const QUICK: &str = "xtask quick";
const QUIET: &str = "xtask test -p greets --test quiet";
const LOUD: &str = "xtask test -p greets --test loud";

fn together() -> String {
    format!("xtask test {}", BESIDE.join(" "))
}

fn changes_wf(also: &str) -> Factory {
    Factory::whose_tests_and_sessions(
        r#"*"xtask test"*) exit 0 ;;"#,
        &format!(
            r#"echo HELLO > {EDITED}
mkdir -p crates/wf/src
echo 'fn greets() {{}}' > crates/wf/src/greets.rs
{also}
chooses '{{"targets":["-p greets --test quiet"],"why":"the greeting is quiet"}}'"#
        ),
    )
}

#[test]
fn code_of_wf_calls_for_the_tests_beside_it_once_together_or_each_alone_under_an_older_xtask() {
    let runs_them = format!("runs_check {RUNS_THEM_TOGETHER}");
    let ran_by_the_session = changes_wf(&runs_them);
    ran_by_the_session.github.lands_on_main(&[TAKES_SEVERAL]);
    ran_by_the_session.works();
    assert_eq!(
        ran_by_the_session.checks(),
        [&together(), QUICK, QUIET],
        "the gate takes the pass its session had on the same files"
    );

    let changes_what_follow_ups_judges = "echo /made-up >> .gitignore";
    let left_to_the_gate = changes_wf(changes_what_follow_ups_judges);
    left_to_the_gate.github.lands_on_main(&[TAKES_SEVERAL]);
    left_to_the_gate.works();
    assert_eq!(left_to_the_gate.checks(), [QUICK, QUIET, &together()]);
    lists_follow_ups_once(&left_to_the_gate);

    let older = changes_wf(&format!("{changes_what_follow_ups_judges}\n{runs_them}"));
    older.works();
    let each_alone = BESIDE.map(|target| format!("xtask test {target}"));
    let quick_and_quiet = [QUICK, QUIET].map(String::from);
    assert_eq!(
        older.checks(),
        [&quick_and_quiet[..], &each_alone].concat(),
        "a session is not offered a check this xtask cannot run"
    );
    lists_follow_ups_once(&older);
}

fn lists_follow_ups_once(factory: &Factory) {
    let body = factory.github.pull_request_body();
    let (_, told) = body.split_once("tends to break them").unwrap();
    let (told, _) = told.split_once("Why that is enough").unwrap();
    assert_eq!(told.matches("follow_ups").count(), 1, "{body}");
    assert!(!body.contains("a file they judge"), "{body}");
}

#[test]
fn a_test_beside_wf_that_failed_the_merge_check_runs_only_among_the_five_in_the_repair() {
    let factory = Factory::whose_tests_and_sessions(
        &format!(
            r#"*"--test quiet" | *"--test own_runner") exit 0 ;;
  *"--test up" | *"--locked xtask check")
    if ! grep -qs hello {EDITED}; then exit 0; fi
    echo 'failed test: tests/up.rs: comes_up'; exit 1 ;;"#
        ),
        &format!(
            r#"mkdir -p crates/wf/src
echo 'fn greets() {{}}' > crates/wf/src/greets.rs
if grep -q 'What the pull request needs' "$WF_PROMPT_FILE"; then
  echo HELLO > {EDITED}
  runs_check {RUNS_THEM_TOGETHER}
  chooses '{{"targets":["-p toy --test up"],"why":"it is the one that failed"}}'
else
  echo hello > {EDITED}
  chooses '{{"targets":["-p greets --test quiet"],"why":"the greeting is quiet"}}'
fi"#
        ),
    );
    factory.github.lands_on_main(&[TAKES_SEVERAL]);
    factory.works();
    factory.merge_check();
    std::fs::remove_file(factory.github.world.at("calls")).unwrap();
    factory.works();
    assert_eq!(factory.prompts_of("work").len(), 2);
    assert_eq!(factory.logged("handover.runs_again").len(), 1);
    assert_eq!(
        factory.checks(),
        [&together(), QUICK],
        "the repair is offered the five together, and the gate takes that pass"
    );
}

const STEPS: &str = "tests/support/issue_steps.txt";
const STEPS_CHANGED: &str = "The steps of the issue program are no longer those in crates/harness/tests/support/issue_steps.txt. Units in flight have the earlier steps in their journals, so the new build hands them back and they start over, also those that only wait to land. To let them carry on, take a new reading with cx.observe_unless_begun_without, which leaves it out where the journal has another step in its place, and take any other new step only where cx.went_on_without_observing says the reading before it was taken. To accept that they start over, change nothing in the program. Then, in either case, run this test once with WF_UPDATE_SNAPSHOTS=1, which writes the file again.";

impl Factory {
    fn whose_session_says_hello() -> Factory {
        let factory = Factory::whose_sessions(&format!(
            r#"echo HELLO > {EDITED}
chooses '{{"targets":["-p greets --test quiet"],"why":"the greeting is quiet"}}'"#
        ));
        factory.xtask_takes_several_targets();
        factory
    }

    fn lands(&self) {
        self.merge_check();
        succeeds(self.runs(&["lane", "--name", "t", "--until-empty"]));
        assert_eq!(
            self.github.greeting_on_main().as_deref(),
            Some("HELLO\n"),
            "{:#}",
            self.github.unit()
        );
    }

    fn database(&self) -> std::path::PathBuf {
        self.github.world.at("state").join(wf::DATABASE_FILE)
    }

    fn journal(&self) -> Vec<String> {
        let sql = Connection::open(self.database()).unwrap();
        let mut steps = sql
            .prepare(
                "SELECT trim(kind || ' ' || coalesce(json_extract(input, '$.name'), ''))
                 FROM effect WHERE unit = 1 ORDER BY attempt, seq",
            )
            .unwrap();
        let steps = steps.query_map([], |row| row.get(0)).unwrap();
        steps.collect::<Result<_, _>>().unwrap()
    }

    fn was_worked_by_a_build_without(&self, readings: &[&str]) {
        let at = jiff::Timestamp::UNIX_EPOCH;
        let earlier = os::Build::of(b"earlier");
        let mut store = store::Store::open(&self.database(), uuid::Uuid::from_u128(1)).unwrap();
        let mut runs = tracker::Runs::new(&mut store);
        let up = tracker::Up {
            lanes: Some(1),
            ..tracker::Up::default()
        };
        let run = runs.up(&up, at).unwrap().run;
        runs.move_to_build(&run, &earlier, || at).unwrap();
        drop(store);
        let sql = Connection::open(self.database()).unwrap();
        for observed in readings {
            let left_out: i64 = sql
                .query_row(
                    "DELETE FROM effect WHERE kind = 'observe' AND json_extract(input, '$.name') = ?1
                     RETURNING seq",
                    [observed],
                    |row| row.get(0),
                )
                .unwrap();
            sql.execute("UPDATE effect SET seq = -seq WHERE seq > ?1", [left_out])
                .unwrap();
            sql.execute("UPDATE effect SET seq = -seq - 1 WHERE seq < 0", [])
                .unwrap();
        }
        let (keeps_the_build, made_by): (String, String) = sql
            .query_row(
                "SELECT name, sql FROM sqlite_master
                 WHERE type = 'trigger' AND sql LIKE '%a step keeps the build that began it%'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        sql.execute_batch(&format!("DROP TRIGGER {keeps_the_build}"))
            .unwrap();
        sql.execute("UPDATE effect SET build = ?1", [earlier.hex()])
            .unwrap();
        sql.execute_batch(&made_by).unwrap();
    }
}

#[test]
fn the_steps_of_an_issue_from_claim_to_landing_are_the_ones_units_in_flight_have_journaled() {
    let factory = Factory::whose_session_says_hello();
    factory.works();
    factory.lands();
    let steps = factory.journal().join("\n") + "\n";
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(STEPS);
    if std::env::var_os("WF_UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&file, &steps).unwrap();
    }
    let kept = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(
        steps == kept,
        "{STEPS_CHANGED}\n\nThe file has:\n{kept}\nThe program now takes:\n{steps}"
    );
}

#[test]
fn a_finished_unit_whose_journal_lacks_a_step_added_since_carries_on_and_lands() {
    let factory = Factory::whose_session_says_hello();
    factory.works();
    let added_since = [CALLS_FOR_GUIDES, RUNS_THEM_TOGETHER, TELLS_THE_REVIEW];
    factory.was_worked_by_a_build_without(&added_since);
    let said = answers(factory.runs(&["--json", "up", "--dry-run"]));
    let in_flight = said["in_flight"].as_array().unwrap();
    assert_eq!(in_flight.len(), 1, "{said:#}");
    assert_eq!(in_flight[0]["fate"], "carries_on", "{said:#}");
    factory.lands();
    assert_eq!(factory.github.unit()["unit"]["attempt"], 1);
    assert_eq!(factory.prompts_of("work").len(), 1);
    for left_out in added_since {
        let step = format!("observe {left_out}");
        assert!(!factory.journal().contains(&step), "{step}");
    }
}
