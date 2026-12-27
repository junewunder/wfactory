#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::EDITED;
use support::github::{GitHub, greeting_test};

#[test]
fn an_issue_is_gated_reviewed_and_given_its_status_before_its_pull_request_opens_and_merges() {
    let github = GitHub::with_a_ready_issue();
    github.the_stack_lander_finds_nothing_to_land();
    github.works_the_issue();
    let until_opened = ["claim", "work", "gate", "review", "status", "pull request"];
    assert_eq!(github.steps(), until_opened, "{:#?}", github.world.calls());
    assert_eq!(github.greeting_on_main(), None);
    github.lands_what_is_finished();
    assert_eq!(
        github.steps(),
        [&until_opened[..], &["merge"]].concat(),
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
    github.another_change_lands();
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
echo '{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"tell_owner","arguments":{{"try":"from-worker","shows":"It greets.","scope":"as_asked","picked":[]}}}}}}' | "$wf" mcp"#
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

fn gathered(github: &GitHub, name: &str) -> String {
    std::fs::read_to_string(lane::gathered_dir(&github.work_tree()).join(name)).unwrap()
}

#[test]
fn a_readers_pull_request_reaches_the_assignment_only_as_a_number_and_link() {
    let github = GitHub::with_a_ready_issue();
    let state = github.world.at("gh");
    std::fs::create_dir_all(state.join("accounts")).unwrap();
    std::fs::write(
        state.join("accounts/reader"),
        r#"{"permission":"read","role_name":"read"}"#,
    )
    .unwrap();
    let number = test_github::fork_opens_from(
        &state,
        "reader-supplied-phrase-branch",
        "Closes o/r#42\nreader-supplied-phrase body",
        "[]",
    );
    let pull = state.join(format!("pr/{number}"));
    std::fs::write(pull.join("author"), "reader").unwrap();
    std::fs::write(pull.join("title"), "reader-supplied-phrase title").unwrap();
    github.works_the_issue();
    let text = gathered(&github, "assignment.json");
    let assignment: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        assignment["pullRequestsBesideClaim"],
        serde_json::json!([{"number": number, "url": format!("https://github.test/o/r/pull/{number}")}])
    );
    assert!(!text.contains("reader-supplied-phrase"), "{text}");
    let prompts = github.world.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    for (role, prompt) in prompts {
        assert!(
            !prompt.contains("reader-supplied-phrase"),
            "{role} received text from a reader's pull request"
        );
    }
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
    let read_first = gathered(&github, "base-tests.txt");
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

const SINCE_REVIEW: &str = "tests-since-review.txt";
const FOUND: &str = "It greets nobody by name.";

fn asked_for_a_fix_that(does: &str) -> GitHub {
    let github = labelled_to_prove();
    github.tests_answer_from_the_greeting();
    github.world.next_review_finds(FOUND);
    github.world.workers_edit_by(&format!(
        r#"if [ -f tests/greets.rs ]; then
echo 'hello reader' > {EDITED}
{does}
else
echo hello > {EDITED}
mkdir -p tests
cat > tests/greets.rs <<'TEST'
{}TEST
fi"#,
        greeting_test("greets", "hello")
    ));
    github.works_the_issue();
    github
}

fn assert_answers_the_first_review(github: &GitHub, answer: &str, table: &str) {
    let commit = |revision| support::git(&github.work_tree(), &["rev-parse", revision]);
    let (reviewed, fixed) = (commit("HEAD^"), commit("HEAD"));
    let body = github.pull_request_body();
    let (first, second) = body.split_once("### Round 2").unwrap();
    let beside_the_findings = format!(
        "**The review** on `{reviewed}`: failed\n\n```text\n{FOUND}\n```\n\n**The proof `new-tests`, counted from this review,** on `{fixed}`: {answer}\n\n```text\n{table}\n```"
    );
    assert!(
        first.contains(&beside_the_findings),
        "Include {beside_the_findings:?} in {first}"
    );
    assert!(!second.contains("counted from this review"), "{second}");
    let read_first = gathered(github, SINCE_REVIEW);
    for expected in [&reviewed, &fixed, answer, table] {
        assert!(
            read_first.contains(expected),
            "Include {expected:?} in {read_first}"
        );
    }
    let lists: Vec<(String, bool)> = github
        .world
        .prompts()
        .into_iter()
        .map(|(role, prompt)| (role, prompt.contains(SINCE_REVIEW)))
        .collect();
    assert_eq!(
        lists,
        [
            ("work", false),
            ("review", false),
            ("work", false),
            ("review", true)
        ]
        .map(|(role, listed)| (role.to_owned(), listed))
    );
}

#[test]
fn a_fix_with_a_test_that_fails_on_the_reviewed_commit_reads_so_beside_the_findings() {
    let github = asked_for_a_fix_that(&format!(
        "cat > tests/names.rs <<'TEST'\n{}TEST",
        greeting_test("names", "reader")
    ));
    assert_eq!(
        github.steps(),
        [
            "claim",
            "work",
            "gate",
            "tests",
            "tests",
            "review",
            "work",
            "gate",
            "tests",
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
    assert_answers_the_first_review(
        &github,
        "a test added since the review fails on the code it read",
        "tests/names.rs: names: fails without the change",
    );
}

#[test]
fn a_fix_of_code_only_is_not_credited_with_the_tests_the_reviewer_already_read() {
    let github = asked_for_a_fix_that(":");
    github.proofs_waited_for_the_little_they_use();
    let body = github.pull_request_body();
    let (_, second) = body.split_once("### Round 2").unwrap();
    assert!(
        second.contains("tests/greets.rs: greets: fails without the change"),
        "{second}"
    );
    assert_answers_the_first_review(
        &github,
        "no test added since the review fails on the code it read",
        "the candidate added no tests",
    );
}

#[test]
fn a_test_that_main_brought_in_since_the_review_is_not_taken_for_one_of_the_fix() {
    let github = asked_for_a_fix_that(&format!(
        r#"commits() {{ git -c user.name=test -c user.email=test@localhost -c commit.gpgsign=false "$@"; }}
git add -A
commits commit -q -m fix
fixed=$(git rev-parse HEAD)
git checkout -q --detach origin/main
mkdir -p tests
cat > tests/names.rs <<'TEST'
{}TEST
git add -A
commits commit -q -m 'a test of somebody else'
git push -q origin HEAD:main
landed=$(git rev-parse HEAD)
git checkout -q -
git reset -q --hard "$fixed"
commits merge -q -m merge "$landed""#,
        greeting_test("names", "reader")
    ));
    let body = github.pull_request_body();
    let (first, _) = body.split_once("### Round 2").unwrap();
    let (_, said) = first
        .split_once("counted from this review,** on `")
        .unwrap();
    assert!(
        said.lines().next().unwrap().ends_with("`: no verdict"),
        "{said}"
    );
    assert!(said.contains("moved since the review"), "{said}");
}

#[test]
fn a_picture_in_the_issue_is_handed_to_the_worker_and_the_reviewer_and_never_published() {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nthe greeting, cut off";
    let upload = "0f8fad5b-d9cb-469f-a165-70867728950e";
    let github = with_body(&format!(
        "The greeting is cut off.\n\n![image](https://github.com/user-attachments/assets/{upload})"
    ));
    let address =
        format!("https://private-user-images.githubusercontent.com/1/2-{upload}.png?jwt=made-up");
    github.renders_the_issue(&format!("<p><img src=\"{address}\"></p>"));
    let served = github.world.at("served");
    std::fs::write(&served, PNG).unwrap();
    let asked = github.world.at("asked");
    github.world.installs(
        "curl",
        &format!("cat >> '{}'\ncat '{}'", asked.display(), served.display()),
    );
    github.works_the_issue();
    assert_eq!(
        std::fs::read_to_string(asked).unwrap(),
        format!("url = \"{address}\"\n")
    );
    let name = "picture-1-the-greeting-is-cut-off.png";
    let tree = github.work_tree();
    assert_eq!(
        std::fs::read(lane::gathered_dir(&tree).join(name)).unwrap(),
        PNG
    );
    let prompts = github.world.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:#?}");
    for (role, prompt) in &prompts {
        assert!(
            prompt.contains(&format!("`.wf-gathered/{name}`")),
            "{role}: {prompt}"
        );
    }
    github.lands_what_is_finished();
    let files = support::git(
        &github.world.at("origin.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert_eq!(files, EDITED);
}

#[test]
fn a_work_session_is_asked_once_for_what_the_owner_can_try_and_a_repair_or_a_review_is_not() {
    let github = GitHub::with_a_ready_issue();
    github.world.gate_needs_lines(2);
    let heard = github.world.at("heard");
    std::fs::write(&heard, "").unwrap();
    github.world.workers_edit_by(&format!(
        r#"echo hello >> {EDITED}
if eval "$WF_SUBMIT --outcome done --report early" 2>> '{heard}'; then
  echo taken >> '{heard}'
else
  wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
  echo '{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"tell_owner","arguments":{{"try":"greet --loud","shows":"It greets.","scope":"as_asked","picked":[]}}}}}}' | "$wf" mcp
fi"#,
        heard = heard.display()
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
        ]
    );
    let heard = std::fs::read_to_string(&heard).unwrap();
    assert_eq!(
        heard.matches("has not called tell_owner").count(),
        1,
        "{heard}"
    );
    assert!(heard.trim_end().ends_with("taken"), "{heard}");
    let body = github.pull_request_body();
    assert!(
        body.contains("    greet --loud\n\nShows: It greets."),
        "{body}"
    );
}

#[test]
fn take_up_shows_the_commit_and_files_and_queues_the_note_for_the_issue_program() {
    use std::io::Write;
    use std::process::Stdio;
    use support::git;

    let github = GitHub::whose_stack_gate_never_runs(support::issue());
    let world = &github.world;
    let repo = world.repo();
    let base = github.tip_of_main();
    git(&repo, &["switch", "-c", "contributed"]);
    std::fs::write(repo.join("file.txt"), "change").unwrap();
    git(&repo, &["add", "file.txt"]);
    git(&repo, &["commit", "-qm", "a contribution"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["push", "-q", "origin", "HEAD:refs/pull/7/head"]);
    git(&repo, &["switch", "main"]);
    let pages = serde_json::json!([{"data":{
        "viewer":{"login":"keeper","__typename":"User"},
        "repository":{"pullRequest":{
            "number":7,"state":"OPEN","url":"https://github.test/o/r/pull/7",
            "author":{"login":"writer","__typename":"User"},"editor":null,"lastEditedAt":null,
            "headRefOid":head,"baseRefOid":base,"title":"hidden title","body":"hidden body",
            "changedFiles":1,"files":{"nodes":[{"path":"file.txt"}]}
        }}
    }}]);
    world.installs(
        "gh",
        &format!(
            r#"case "$*" in
    *TakeUp*) echo '{pages}' ;;
    *) exec '{}' "$@" ;;
esac"#,
            world.at("fake-gh").display()
        ),
    );
    let note = "Add a check";
    let mut command = github.runs(&["tracker", "take-up", "7", "--note", note, "--json"]);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{head}").unwrap();
    let output = child.wait_with_output().unwrap();
    let shown = String::from_utf8(output.stderr).unwrap();
    assert!(
        output.status.success() && shown.contains("file.txt") && shown.contains(&head),
        "{shown}"
    );
    let added: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(added["key"], "pull:o/r#7");
    let unit = &github.unit()["unit"];
    assert_eq!(unit["kind"], "issue");
    assert_eq!(unit["starts_from"], head);
    assert_eq!(unit["payload"]["note"], note);
    assert!(!unit.to_string().contains("hidden"));
}

#[test]
fn the_gate_status_uses_the_factory_token_only_after_git_push() {
    let github = GitHub::with_a_ready_issue();
    github.asks_for_a_fresh_factory_token();
    let ssh = github.world.at("bin/ssh");
    let original = std::fs::read_to_string(&ssh).unwrap();
    github.world.installs(
        "ssh",
        &format!(
            r#"
case "${{GH_TOKEN:-}}:${{GH_ENTERPRISE_TOKEN:-}}" in *synthetic-factory-*) exit 1 ;; esac
{original}"#
        ),
    );
    github.works_the_issue();
    assert!(
        github.steps().contains(&"status"),
        "{:#?}",
        github.world.calls()
    );
    github.sent_as_factory("api --silent");
}
