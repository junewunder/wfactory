#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::json;
use support::runner::Runner;
use support::trial_case::{ANSWER, Case, sessions};

#[test]
fn a_worker_that_asks_first_is_answered_from_the_case_and_then_judged() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(":", "echo 'hello, world' >> greeting.txt");
    let trial = case.records(&[]);
    assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
    assert_eq!(trial["ending"], json!({"how": "handed_in"}));
    assert_eq!(
        trial["facts"]["questions"],
        json!([{
            "question": "Greet whom?",
            "detail": "",
            "options": [],
            "changed_paths": [],
            "answer": {"note": ANSWER},
        }])
    );
    assert_eq!(
        case.github.world.saw(),
        ["hidden", "readable", "readable"],
        "the asking session cannot find the answer, and the same search finds it once given"
    );
}

#[test]
fn a_runner_that_died_after_the_answer_goes_on_without_giving_it_again() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(
        "echo 1 > first.txt",
        concat!(test_services::wait_in_sh!(until r#"[ -f "$saw.go" ] || [ ! -d "$(dirname "$saw")" ]"#, "the test to let the worker go on"), "; asks"),
    );
    let mut runner = Runner::starts(case.runs(&[]));
    runner.wait_until("the answered session started", || {
        case.github.world.saw().len() == 2
    });
    runner.dies_with_its_lane();
    case.lets_the_worker_go_on();

    let trial = case.records(&[]);
    let questions = trial["facts"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2, "{trial:#}");
    assert_eq!(questions[0]["answer"], json!({"note": ANSWER}));
    assert_eq!(questions[0]["changed_paths"], json!(["first.txt"]));
    let why = questions[1]["unanswered"].as_str().unwrap();
    assert!(why.contains("given once"), "{why}");
    assert_eq!(trial["ending"]["how"], "asked_unanswered");
}

#[test]
fn what_a_worker_changed_before_asking_is_recorded_committed_or_not() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(
        "mkdir tests; echo 'exit 0' > tests/greets.sh; git add tests; \
         git -c user.name=t -c user.email=t@localhost commit -q -m wip; echo 'exit 0' > tests/gr\u{fc}\u{df}t.sh",
        ":",
    );
    let trial = case.records(&[]);
    assert_eq!(
        trial["facts"]["questions"][0]["changed_paths"],
        json!(["tests/greets.sh", "tests/gr\u{fc}\u{df}t.sh"]),
        "{trial:#}"
    );
    assert_eq!(trial["verdict"], json!({"is": "fail"}), "{trial:#}");
}

#[test]
fn a_question_with_no_recorded_answer_ends_the_trial_without_a_verdict_or_a_second_session() {
    let case = Case::new("development");
    case.worker_asks(":", ":");
    let trial = case.records(&[]);
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    assert_eq!(trial["ending"]["how"], "asked_unanswered");
    let why = trial["facts"]["questions"][0]["unanswered"]
        .as_str()
        .unwrap();
    assert!(why.contains("no recorded answer"), "{why}");
    assert_eq!(sessions(&trial), 1);
}

#[test]
fn a_second_question_ends_the_trial_without_a_verdict() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(":", "asks");
    let trial = case.records(&[]);
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    assert_eq!(trial["ending"]["how"], "asked_unanswered");
    let questions = trial["facts"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2, "{trial:#}");
    assert_eq!(questions[0]["answer"], json!({"note": ANSWER}));
    assert!(questions[1]["unanswered"].is_string(), "{trial:#}");
    assert_eq!(sessions(&trial), 2);
}

#[test]
fn a_question_asked_once_the_waits_are_used_up_is_recorded_as_unanswered() {
    let case = Case::new("development");
    case.records_an_answer();

    case.worker_asks(
        "waits_on_jobs_first 1; echo 1 > first.txt",
        "echo 2 > second.txt; asks",
    );
    let second = case.records(&[]);
    let questions = second["facts"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2, "{second:#}");
    assert_eq!(questions[0]["answer"], json!({"note": ANSWER}));
    assert_eq!(questions[0]["changed_paths"], json!(["first.txt"]));
    assert_eq!(
        questions[1]["changed_paths"],
        json!(["first.txt", "second.txt"])
    );

    std::fs::remove_file(case.github.world.at("saw")).unwrap();
    case.worker_asks("waits_on_jobs_first 2; echo 1 > first.txt", ":");
    let first = case.records(&["--repeat", "2"]);
    let questions = first["facts"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 1, "{first:#}");
    assert_eq!(questions[0]["question"], "Greet whom?");
    assert_eq!(questions[0]["changed_paths"], json!(["first.txt"]));

    for trial in [&second, &first] {
        assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
        assert_eq!(trial["ending"]["how"], "asked_unanswered", "{trial:#}");
        assert_eq!(sessions(trial), 3, "{trial:#}");
        let last = trial["facts"]["questions"].as_array().unwrap().last();
        let why = last.unwrap()["unanswered"].as_str().unwrap();
        assert!(why.contains("used up its waits"), "{why}");
    }
}

#[test]
fn a_question_filed_by_a_worker_that_then_claims_done_unchanged_keeps_the_no_change_ending() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(
        r#"files_a_question 'Greet whom?' > "$saw.filed"; for _ in asked taken; do eval "$WF_SUBMIT --outcome done --report 'nothing to do'" && break; done; exit 0"#,
        ":",
    );
    let trial = case.records(&[]);
    let filed = std::fs::read_to_string(case.github.world.at("saw.filed")).unwrap();
    assert!(filed.contains("Greet whom?"), "{filed}");
    assert_eq!(sessions(&trial), 1, "{trial:#}");
    assert_eq!(trial["ending"]["how"], "needs", "{trial:#}");
    let why = trial["ending"]["why"].as_str().unwrap();
    assert!(why.contains("no file changed"), "{why}");
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    assert!(trial["facts"].get("questions").is_none(), "{trial:#}");
    assert!(
        !trial.to_string().contains("used up its waits"),
        "{trial:#}"
    );
}

#[test]
fn a_question_an_earlier_session_left_open_is_not_what_the_last_one_asked() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(
        "[ -s \"$saw.filed\" ] || files_a_question 'Which greeting?' > \"$saw.filed\"; waits_on_jobs_first 2",
        ":",
    );
    let trial = case.records(&[]);
    let filed = std::fs::read_to_string(case.github.world.at("saw.filed")).unwrap();
    assert!(filed.contains("Which greeting?"), "{filed}");
    assert_eq!(sessions(&trial), 3, "{trial:#}");
    assert_eq!(trial["ending"]["how"], "asked_unanswered", "{trial:#}");
    let questions = trial["facts"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 1, "{trial:#}");
    assert_eq!(questions[0]["question"], "Greet whom?");
}
