#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::EDITED;
use support::github::{GitHub, greeting_test};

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
fn an_issue_whose_arm_hides_a_tool_is_worked_by_the_claude_registered_to_hide_it() {
    let github = GitHub::with_a_ready_issue();
    github.world.claude_records_its_calls();
    let payload =
        serde_json::json!({"repo": "o/r", "number": 42, "arm": "current+no-tool-read_inputs"});
    wf::ensure_unit(
        &github.world.at("state"),
        "github:o/r#42",
        &wf::NewUnit {
            title: "Say hello",
            body: "",
            kind: "issue",
            needs: &[],
            starts_from: None,
            payload: Some(&payload),
            labels: &[],
            priority: 0,
        },
    )
    .unwrap();
    github.works_the_issue();
    support::only_the_work_session_lacks(&github.world.claude_calls(), "read_inputs");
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

fn with_body(body: &str) -> GitHub {
    let mut asked = support::issue();
    asked["body"] = serde_json::json!(body);
    GitHub::with_issue(asked)
}

#[test]
fn acceptance_that_passes_without_the_change_goes_back_before_review_and_both_answers_reach_the_pr()
{
    let command = "sh tests/greet 'hello reader'";
    let github = with_body(&format!(
        "Greet the reader.\n\n```acceptance\n{command}\n```"
    ));
    github.world.installs("wfactory", "exit 75");
    github.world.workers_edit_by(&format!(
        r#"echo 'hello reader' > {EDITED}
mkdir -p tests
if [ -f tests/greet ]; then
  echo 'grep -qx "$1" {EDITED}' > tests/greet
else
  echo 'echo "diagnostic from the candidate"' > tests/greet
fi"#
    ));
    github.works_the_issue();
    assert_eq!(
        github.steps(),
        [
            "claim",
            "work",
            "gate",
            "work",
            "gate",
            "review",
            "status",
            "pull request"
        ],
        "{:#?}",
        github.unit()
    );
    let finding = "the command passes without the change";
    let prompts = github.world.prompts();
    assert!(
        prompts[1].1.contains(finding) && prompts[1].1.contains(command),
        "{prompts:#?}"
    );
    assert!(
        !prompts[2].1.contains(finding),
        "Keep the review independent"
    );

    github.lands_what_is_finished();
    assert_eq!(github.greeting_on_main().as_deref(), Some("hello reader\n"));
    let body = github.pull_request_body();
    let observed = body.split_once("## What the harness observed").unwrap().1;
    assert!(
        !observed.contains("diagnostic from the candidate"),
        "{observed}"
    );
    let (first, second) = observed.split_once("### Round 2").unwrap();
    for (round, revision, answer) in [
        (first, "main^2^", finding),
        (
            second,
            "main^2",
            "passes on the candidate and fails without the change",
        ),
    ] {
        let commit = support::git(&github.world.at("origin.git"), &["rev-parse", revision]);
        for expected in [command, &format!("**Acceptance** on `{commit}`"), answer] {
            assert!(round.contains(expected), "Include {expected:?} in {round}");
        }
    }
}

fn assert_handed_back(github: &GitHub, reason: &str) {
    let unit = github.unit();
    let ended = unit["transitions"].as_array().unwrap().last().unwrap();
    assert_eq!(ended["to"], "queued", "{unit:#}");
    assert!(ended["note"].as_str().unwrap().contains(reason), "{unit:#}");
}

#[test]
fn ambiguous_acceptance_is_handed_back_before_any_session() {
    for body in [
        "```acceptance\ntrue\n```\n\n~~~acceptance\nfalse\n~~~",
        "```acceptance\ntrue\nfalse\n```",
    ] {
        let github = with_body(body);
        github.works_the_issue();
        assert_handed_back(&github, "acceptance");
        assert_eq!(
            github.steps(),
            ["claim"],
            "Fix {body:?} before starting work"
        );
    }
}

#[test]
fn acceptance_that_cannot_tell_hands_the_unit_back_instead_of_spending_another_round() {
    let github = with_body("```acceptance\nexit 75\n```");
    github.works_the_issue();
    assert_handed_back(&github, "could not tell");
    assert_eq!(github.steps(), ["claim", "work", "gate"]);
}

#[test]
fn a_failed_gate_and_failing_acceptance_share_three_rounds() {
    let github = with_body("```acceptance\nexit 3\n```");
    github.world.gate_needs_lines(2);
    github.works_the_issue();
    let prompts = github.world.prompts();
    assert_eq!(
        github.steps(),
        ["claim", "work", "gate", "work", "gate", "work", "gate"]
    );
    assert!(prompts[1].1.contains(support::GATE_FINDING), "{prompts:#?}");
    let finding = "the command fails on the candidate (exit 3)";
    assert!(prompts[2].1.contains(finding), "{prompts:#?}");
    let unit = github.unit();
    let ended = unit["transitions"].as_array().unwrap().last().unwrap();
    assert_eq!(ended["to"], "stuck", "{unit:#}");
    assert!(
        ended["note"].as_str().unwrap().contains(finding),
        "{unit:#}"
    );
}

#[test]
fn neither_a_comment_nor_what_the_worker_tells_the_owner_supplies_acceptance() {
    let mut asked = support::issue();
    asked["comments"] = serde_json::json!([{
        "id": "C_wf_1", "author": {"login": "keeper"}, "authorAssociation": "OWNER",
        "createdAt": "2026-01-01T00:00:00Z", "includesCreatedEdit": false,
        "body": "```acceptance\nfrom-comment\n```", "url": "https://github.test/o/r/issues/42#comment-1"
    }]);
    let github = GitHub::with_issue(asked);
    for name in ["from-comment", "from-worker"] {
        github.world.installs(
            name,
            &format!("touch '{}'; exit 75", github.world.at("ran").display()),
        );
    }
    github.world.workers_edit_by(&format!(
        r#"echo hello > {EDITED}
wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
echo '{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"tell_owner","arguments":{{"try":"from-worker","shows":"It greets.","scope":"as_asked"}}}}}}' | "$wf" mcp"#
    ));
    github.works_the_issue();
    assert_eq!(
        github.steps(),
        ["claim", "work", "gate", "review", "status", "pull request"]
    );
    assert!(github.pull_request_body().contains("from-worker"));
    assert!(!github.world.at("ran").exists());
}

fn labelled_to_prove() -> GitHub {
    let mut asked = support::issue();
    asked["labels"] = serde_json::json!([{"name": "wf-prove"}]);
    GitHub::with_issue(asked)
}

fn adds_a_test_in_each_round(first: &str, then: &str) -> String {
    format!(
        r#"echo 'hello reader' > {EDITED}
mkdir -p tests
if [ -f tests/greets.rs ]; then
cat > tests/greets.rs <<'TEST'
{then}TEST
else
cat > tests/greets.rs <<'TEST'
{first}TEST
fi"#
    )
}

#[test]
fn a_labelled_issue_goes_back_until_a_new_test_fails_without_the_change_and_the_body_has_both_proofs()
 {
    let github = labelled_to_prove();
    github.main_holds_a_test("polite", "good day");
    github.tests_answer_from_the_greeting();
    github.world.workers_edit_by(&format!(
        "{}\ncat > tests/polite.rs <<'TEST'\n{}TEST",
        adds_a_test_in_each_round(
            &greeting_test("greets", ""),
            &greeting_test("greets", "hello reader")
        ),
        greeting_test("polite", "reader")
    ));
    github.works_the_issue();
    assert_eq!(
        github.steps(),
        [
            "claim",
            "work",
            "gate",
            "tests",
            "tests",
            "tests",
            "work",
            "gate",
            "tests",
            "tests",
            "tests",
            "review",
            "status",
            "pull request"
        ],
        "{:#?}",
        github.unit()
    );
    github.proofs_waited_for_the_little_they_use();
    let table = "tests/greets.rs: greets: passes either way";
    let prompts = github.world.prompts();
    let told: Vec<(&str, bool, bool)> = prompts
        .iter()
        .map(|(role, prompt)| {
            (
                role.as_str(),
                prompt.contains(table),
                prompt.contains("base-tests.txt"),
            )
        })
        .collect();
    assert_eq!(
        told,
        [
            ("work", false, false),
            ("work", true, false),
            ("review", false, true)
        ],
        "{prompts:#?}"
    );
    let fails_as_it_was = "- fails on the candidate: polite (tests/polite.rs)";
    let tree = lane::work_tree(&github.world.at("state"), wf::UnitId(1), 1);
    let read_first =
        std::fs::read_to_string(lane::gathered_dir(&tree).join("base-tests.txt")).unwrap();
    assert!(read_first.contains(fails_as_it_was), "{read_first}");

    github.lands_what_is_finished();
    assert_eq!(github.greeting_on_main().as_deref(), Some("hello reader\n"));
    let body = github.pull_request_body();
    let (first, second) = body.split_once("### Round 2").unwrap();
    for (round, revision, new_tests, finding) in [
        (first, "main^2^", "failed", table),
        (
            second,
            "main^2",
            "passed",
            "tests/greets.rs: greets: fails without the change",
        ),
    ] {
        let commit = support::git(&github.world.at("origin.git"), &["rev-parse", revision]);
        for expected in [
            &format!("**The proof `new-tests`** on `{commit}`: {new_tests}"),
            finding,
            &format!("**The proof `base-tests`** on `{commit}`: failed"),
            fails_as_it_was,
        ] {
            assert!(round.contains(expected), "Include {expected:?} in {round}");
        }
    }
}

#[test]
fn an_issue_without_the_label_never_runs_the_proofs_over_a_test_that_passes_either_way() {
    let github = GitHub::with_a_ready_issue();
    github.main_holds_a_test("polite", "good day");
    github.tests_answer_from_the_greeting();
    let passes = greeting_test("greets", "");
    github
        .world
        .workers_edit_by(&adds_a_test_in_each_round(&passes, &passes));
    github.works_the_issue();
    assert_eq!(
        github.steps(),
        ["claim", "work", "gate", "review", "status", "pull request"],
        "Run the proofs only for an issue labelled wf-prove"
    );
    assert!(!github.pull_request_body().contains("The proof"));
}

#[test]
fn proofs_that_cannot_tell_read_no_verdict_and_the_work_goes_on_to_review() {
    let github = labelled_to_prove();
    github.main_holds_a_test("polite", "good day");
    github.tests_run("exit 75");
    let passes = greeting_test("greets", "");
    github.world.workers_edit_by(&format!(
        "{}\nrm tests/polite.rs",
        adds_a_test_in_each_round(&passes, &passes)
    ));
    github.works_the_issue();
    assert_eq!(
        github.steps(),
        [
            "claim",
            "work",
            "gate",
            "tests",
            "tests",
            "review",
            "status",
            "pull request"
        ],
        "{:#?}",
        github.unit()
    );
    let body = github.pull_request_body();
    for proof in ["new-tests", "base-tests"] {
        let (_, said) = body
            .split_once(&format!("**The proof `{proof}`** on `"))
            .unwrap();
        let line = said.lines().next().unwrap();
        assert!(line.ends_with("`: no verdict"), "{line}");
        assert!(said.contains("could not run: exit 75"), "{said}");
    }
}
