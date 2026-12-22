#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::EDITED;
use support::github::GitHub;

#[test]
fn an_issue_is_gated_reviewed_and_given_its_status_before_its_pull_request_opens_and_merges() {
    let github = GitHub::with_a_ready_issue();
    github.works_the_issue();
    let until_opened = ["claim", "work", "gate", "review", "status", "pull request"];
    assert_eq!(github.steps(), until_opened, "{:#?}", github.world.calls());
    assert_eq!(github.greeting_on_main(), None);
    github.lands_what_is_finished();
    assert_eq!(
        github.steps(),
        [&until_opened[..], &["stack gate", "merge"]].concat(),
        "{:#?}",
        github.world.calls()
    );
    let unit = github.unit();
    let ended = unit["transitions"].as_array().unwrap().last().unwrap();
    assert_eq!(ended["to"], "done", "{unit:#}");
    assert_eq!(ended["note"], format!("landed {}", github.tip_of_main()));
    assert_eq!(github.greeting_on_main().as_deref(), Some("hello\n"));
    let prompts = github.world.prompts();
    for (role, prompt) in &prompts {
        assert!(
            prompt.contains("github:o/r#42") && prompt.contains("assignment.json"),
            "{role}: {prompt}"
        );
    }
}

#[test]
fn what_the_reviewer_finds_reaches_the_next_session_before_anything_is_published() {
    let github = GitHub::with_a_ready_issue();
    let findings = "Greet the reader twice: \"hello\" isn't enough.";
    github.world.next_review_finds(findings);
    github.works_the_issue();
    github.lands_what_is_finished();
    assert_eq!(
        github.steps(),
        [
            "claim",
            "work",
            "gate",
            "review",
            "work",
            "gate",
            "review",
            "status",
            "pull request",
            "stack gate",
            "merge"
        ],
        "{:#?}",
        github.world.calls()
    );
    let prompts = github.world.prompts();
    let hears: Vec<(&str, bool)> = prompts
        .iter()
        .map(|(role, prompt)| (role.as_str(), prompt.contains(findings)))
        .collect();
    assert_eq!(hears[..2], [("work", false), ("review", false)]);
    assert_eq!(hears[2], ("work", true));
    assert_eq!(github.greeting_on_main().as_deref(), Some("hello\nhello\n"));
}

fn leaves_the_owner_to_judge_a_worker_who_edits_by(script: &str) {
    let github = GitHub::with_a_ready_issue();
    github.world.workers_edit_by(script);
    github.works_the_issue();
    github.lands_what_is_finished();
    assert_eq!(
        github.steps(),
        ["claim", "work"],
        "{:#?}",
        github.world.calls()
    );
    let unit = github.unit();
    let ended = unit["transitions"].as_array().unwrap().last().unwrap();
    assert_eq!(ended["to"], "stuck", "{unit:#}");
    let note = ended["note"].as_str().unwrap();
    for said in ["needs: ", "no file changed", "scripted work"] {
        assert!(note.contains(said), "{said:?} is missing from: {note}");
    }
    assert_eq!(github.greeting_on_main(), None);
}

#[test]
fn done_with_no_edit_asks_the_owner_and_is_neither_gated_reviewed_nor_published() {
    leaves_the_owner_to_judge_a_worker_who_edits_by(":");
}

#[test]
fn an_edit_and_a_second_commit_undoing_it_ask_the_owner_like_no_edit() {
    leaves_the_owner_to_judge_a_worker_who_edits_by(&format!(
        r#"commits() {{ git -c user.name=test -c user.email=test@localhost -c commit.gpgsign=false commit -q -m "$1"; }}
echo hello > {EDITED}
git add {EDITED}
commits edit
git rm -q {EDITED}
commits undo"#
    ));
}
