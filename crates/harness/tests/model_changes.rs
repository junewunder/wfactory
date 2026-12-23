#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::process::Command;

use support::{answers, succeeds};
use tracing_subscriber::layer::SubscriberExt;
use wf::{Value, json};

fn log(state: &Path, events: impl FnOnce()) {
    let (layer, _guard) = logdb::open(&wf::log_path(state), "fixture".into(), |error| {
        panic!("{error}")
    })
    .unwrap();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), events);
}

fn work(provider: &str, worker: &str, reported_model: Option<&str>) {
    tracing::info!(name: "session.ended", provider, worker, reported_model);
}

fn review(reported_model: Option<&str>) {
    tracing::info!(name: "review.ended", provider = "one", worker = "writer", reported_model);
}

fn factory(state: &Path, args: &[&str]) -> Command {
    let mut command = support::wfactory(state);
    command
        .current_dir(state)
        .env("WF_STATE_DIR", state)
        .env("WF_GITHUB_FILE", state.join("github.json"))
        .args(args);
    command
}

fn run(state: &Path) -> Value {
    succeeds(factory(state, &["schedule", "run", "model-changes"]));
    answers(factory(state, &["--json", "tracker", "question", "list"]))
}

#[test]
fn a_change_asks_the_owner_once_even_after_a_harness_reset() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    log(state, || {
        work("one", "writer", Some("model-a"));
        work("one", "writer", None);
        work("one", "writer", Some("model-b"));
    });
    let questions = run(state);
    assert_eq!(questions.as_array().unwrap().len(), 1);
    let question = &questions[0];
    let name = question["name"].as_str().unwrap();
    assert!(
        name.contains("writer") && name.contains("model-b"),
        "{name}"
    );
    assert_eq!(
        question["title"],
        "The harness has not been re-examined for model-b"
    );
    let detail = question["detail"].as_str().unwrap();
    assert!(
        detail.contains("model-a")
            && detail.contains("1 session")
            && detail.contains("harness reset"),
        "{detail}"
    );
    let status = || answers(factory(state, &["--json", "status"]));
    let open = &status()["needs_the_owner"]["questions"];
    assert_eq!(open.as_array().unwrap().len(), 1);
    assert_eq!(open[0]["question"], format!("q:{name}"));
    assert_eq!(open[0]["title"], question["title"]);
    assert_eq!(open[0]["waiting"], 0);
    log(state, || work("one", "writer", Some("model-b")));
    assert_eq!(run(state), questions, "Keep the open question across runs");

    succeeds(factory(
        state,
        &["tracker", "answer", name, "--note", "harness reset"],
    ));
    let answered = run(state);
    assert_eq!(answered.as_array().unwrap().len(), 1);
    assert_eq!(answered[0]["resolution"]["note"], "harness reset");
    assert_eq!(status()["needs_the_owner"]["questions"], json!([]));
}

#[test]
fn only_compare_reported_models_for_the_same_provider_worker_and_step() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    log(state, || {
        work("one", "writer", None);
        review(None);
        for _ in 0..2 {
            work("one", "writer", Some("a"));
            review(Some("b"));
            work("two", "writer", Some("c"));
            work("one", "other", Some("d"));
        }
        work("one", "writer", Some(""));
        review(None);
    });
    assert_eq!(run(state), json!([]));

    log(state, || {
        work("one", "writer", Some("new"));
        review(Some("new"));
        work("two", "writer", Some("new"));
        work("one", "other", Some("new"));
    });
    let questions = run(state);
    assert_eq!(
        questions.as_array().unwrap().len(),
        3,
        "Ask once for each worker on the new model, even if it both works and reviews"
    );
}

#[test]
fn a_review_change_counts_only_the_latest_run_of_the_new_model() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    log(state, || {
        review(Some("model-2.0"));
        review(Some("model-1"));
        review(Some("model-2.0"));
        review(None);
        review(Some("model-2.0"));
        review(None);
    });
    let questions = run(state);
    assert_eq!(questions.as_array().unwrap().len(), 1);
    assert_eq!(
        questions[0]["title"],
        "The harness has not been re-examined for model-2.0"
    );
    let detail = questions[0]["detail"].as_str().unwrap();
    assert!(
        detail.contains("model-1") && detail.contains("2 sessions") && detail.contains("review"),
        "{detail}"
    );
    log(state, || review(Some("model-2-0")));
    assert_eq!(
        run(state).as_array().unwrap().len(),
        2,
        "Keep model-2.0 and model-2-0 distinct in question names"
    );
}
