#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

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
