#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;

use lane::Clock;
use pulls::{FailedChecks, Outcome, Ran, Rerun, Verdict, WhichCommit, failed};
use serde_json::{Value, json};
use wf::{CheckRecord, Checkout, Gh, SignedDuration, Starting, Timestamp, WordsFrom};

const SHOWN: &str = "PullRequestShown";
const ON_COMMIT: &str = "ChecksOnCommit";
const ON_OTHERS: &str = "ChecksOnOpenPullRequests";
const WHO_MAY: &str = "WhoMayRerun";
const HOW_MERGED: &str = "HowItWasMerged";
const WRITERS: &str = "Writers";
const RUNS: &str = "runs";
const POSTED: &str = "posted";
const REFUSES: &str = "refuses";
const OLD_GH: &str = "old-gh";
const ESCAPES_ALLOWED: &str = "--allow-escape-sequences";
const HEAD: &str = "c1";
const BASE: &str = "b2";
const BEGAN: &str = "b1";
const MERGE: &str = "m3";
const BEFORE_THE_MERGE: &str = "b0";
const RECENT: &str = "2026-01-01T00:00:00Z";
const LONG_AGO: &str = "2025-12-20T00:00:00Z";
const STUCK: &str = "test stuck has been running for over 60 seconds";

struct World {
    dir: tempfile::TempDir,
    clock: Arc<lane::VirtualClock>,
    gh: Gh,
}

fn began() -> Timestamp {
    "2026-01-02T05:00:00Z".parse().unwrap()
}

fn page(nodes: &[Value]) -> Value {
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn rollup(checks: &[Value]) -> Value {
    json!({"statusCheckRollup": {"contexts": page(checks)}})
}

fn job_url(run: u64, job: u64) -> String {
    format!("https://github.com/o/r/actions/runs/{run}/job/{job}")
}

fn check_of(event: &str, run: u64, job: u64, ended: &str) -> Value {
    json!({
        "__typename": "CheckRun", "id": format!("CR_{job}"), "name": "test", "startedAt": "2026-01-02T03:04:05Z",
        "conclusion": ended, "status": "COMPLETED", "detailsUrl": job_url(run, job),
        "checkSuite": {"app": {"slug": "github-actions"}, "workflowRun": {"event": event, "workflow": {"name": "ci"}}},
    })
}

fn check(run: u64, job: u64, ended: &str) -> Value {
    check_of("pull_request", run, job, ended)
}

fn workflow_run(id: u64, attempt: u64, status: &str, at: &str) -> Value {
    json!({
        "id": id, "run_attempt": attempt, "status": status, "run_started_at": at,
        "html_url": format!("https://github.com/o/r/actions/runs/{id}"),
    })
}

fn job(run: u64, id: u64, attempt: u64, ended: Option<&str>) -> Value {
    json!({
        "id": id, "name": "test", "run_attempt": attempt, "conclusion": ended,
        "status": if ended.is_some() { "completed" } else { "in_progress" },
        "started_at": format!("2026-01-02T0{attempt}:30:00Z"), "html_url": job_url(run, id),
    })
}

fn log_of(failing: &[&str]) -> String {
    let mut lines = vec![
        String::from("     Running tests/lamp.rs (target/debug/deps/lamp-0123456789abcdef)"),
        String::new(),
        format!("running {} tests", failing.len() + 1),
        String::from("test always ... ok"),
    ];
    lines.extend(
        failing
            .iter()
            .map(|name| format!("test {name} ... \u{1b}[31mFAILED\u{1b}[m")),
    );
    lines.extend([String::new(), String::from("failures:"), String::new()]);
    for name in failing {
        lines.extend([
            format!("---- {name} stdout ----"),
            format!("thread '{name}' panicked at tests/lamp.rs:7:5:"),
            String::from("dark"),
            String::new(),
        ]);
    }
    lines.push(String::from("failures:"));
    lines.extend(failing.iter().map(|name| format!("    {name}")));
    lines.extend([
        String::new(),
        format!(
            "test result: FAILED. 1 passed; {} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
            failing.len()
        ),
    ]);
    lines
        .iter()
        .map(|line| format!("2026-01-02T03:04:05.0000000Z {line}\n"))
        .collect()
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh
cd '{}'
for given in \"$@\"; do
  case \"$given\" in
    *'query {ON_COMMIT}('*) on_commit=1;;
    *'query {SHOWN}('*) asked={SHOWN};;
    *'query {ON_OTHERS}('*) asked={ON_OTHERS};;
    *'query {WHO_MAY}('*) asked={WHO_MAY};;
    *'query {HOW_MERGED}('*) asked={HOW_MERGED};;
    *'query {WRITERS}('*) asked={WRITERS};;
    others=*) asked=$asked-after-${{given#others=}};;
    commit=*) [ -n \"$on_commit\" ] && asked=on-${{given#commit=}};;
    */compare/*) asked=compare-${{given##*/}};;
    *'/actions/runs?head_sha={HEAD}&'*) asked={RUNS};;
    */rerun-failed-jobs)
      echo \"$given\" >> {POSTED}
      if [ -f {REFUSES} ]; then cat {REFUSES} >&2; exit 1; fi
      exit 0;;
    */jobs?filter=all*) run=${{given%/jobs*}}; asked=jobs-${{run##*/}};;
    */attempts/2) run=${{given%/attempts*}}; asked=attempt-${{run##*/}};;
    */logs) job=${{given%/logs}}; asked=log-${{job##*/}}; is_log=1;;
    {ESCAPES_ALLOWED}) allowed=1;;
  esac
done
if [ -n \"$allowed\" ] && [ -f {OLD_GH} ]; then echo 'unknown flag: {ESCAPES_ALLOWED}' >&2; exit 1; fi
if [ -n \"$is_log\" ] && [ -z \"$allowed\" ] && [ ! -f {OLD_GH} ]; then
  echo 'the response contains terminal escape sequences; pass {ESCAPES_ALLOWED} to output it anyway' >&2; exit 1
fi
if [ ! -f \"$asked\" ]; then echo \"no answer to $*\" >&2; exit 1; fi
exec cat \"$asked\"
",
                dir.path().display()
            ),
        )
        .unwrap();
        let clock = Arc::new(lane::VirtualClock::new(began()));
        let mut gh = Gh {
            program,
            ..Gh::on(clock.clone())
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let world = World { dir, clock, gh };
        world.shows(&[check(10, 100, "FAILURE")]);
        world.logs(100, &["dims"]);
        world.runs(&[workflow_run(10, 1, "completed", "2026-01-02T03:00:00Z")]);
        world.base_has(BASE, &[]);
        world.base_has(BEGAN, &[]);
        world.writes(
            &format!("compare-{BASE}...{HEAD}"),
            &json!({"began": BEGAN, "commits": [HEAD], "total": 1}).to_string(),
        );
        world.others(&[]);
        world.permits("WRITE");
        world
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn writes(&self, name: &str, text: &str) {
        std::fs::write(self.root().join(name), text).unwrap();
    }

    fn shows(&self, checks: &[Value]) {
        self.shows_in_state("OPEN", checks);
    }

    fn shows_in_state(&self, state: &str, checks: &[Value]) {
        let answer = json!({"data": {"viewer": {"login": "ada"}, "repository": {"pullRequest": {
            "id": "PR_7", "number": 7, "url": "https://github.com/o/r/pull/7", "title": "Fix the lamp", "body": "",
            "state": state, "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            "reviewDecision": null, "headRefOid": HEAD, "headRefName": "fix-lamp", "baseRefName": "main",
            "baseRef": {"target": {"oid": BASE}}, "author": {"__typename": "User", "login": "ada"},
            "reviewRequests": page(&[]), "latestOpinionatedReviews": page(&[]), "reviewThreads": page(&[]),
            "commits": {"nodes": [{"commit": rollup(checks)}]},
        }}}});
        self.writes(SHOWN, &answer.to_string());
    }

    fn base_has(&self, commit: &str, checks: &[Value]) {
        let answer = json!({"data": {"repository": {"object": rollup(checks)}}});
        self.writes(&format!("on-{commit}"), &answer.to_string());
    }

    fn others(&self, others: &[(u64, &str, Value)]) {
        self.others_on_page(ON_OTHERS, others, None);
    }

    fn others_on_page(&self, page: &str, others: &[(u64, &str, Value)], next: Option<&str>) {
        let nodes: Vec<Value> = others
            .iter()
            .map(|(number, updated, check)| {
                json!({
                    "id": format!("PR_{number}"), "number": number,
                    "url": format!("https://github.com/o/r/pull/{number}"), "updatedAt": updated,
                    "headRefOid": format!("o{number}"),
                    "commits": {"nodes": [{"commit": rollup(std::slice::from_ref(check))}]},
                })
            })
            .collect();
        let answer = json!({"data": {"repository": {
            "pullRequest": {"isCrossRepository": false}, "pullRequests": {
                "totalCount": 900, "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}, "nodes": nodes,
            },
        }}});
        self.writes(page, &answer.to_string());
    }

    fn compares(&self, base: &str, head: &str, began: &str, commits: &[&str]) {
        let answer = json!({"began": began, "commits": commits, "total": commits.len()});
        self.writes(&format!("compare-{base}...{head}"), &answer.to_string());
    }

    fn is_merged_from(&self, before: &str) {
        self.shows_in_state("MERGED", &[check(10, 100, "FAILURE")]);
        let answer = json!({"data": {"repository": {"pullRequest": {
            "baseRefOid": before, "mergeCommit": {"oid": MERGE},
        }}}});
        self.writes(HOW_MERGED, &answer.to_string());
        self.writes(&format!("compare-{MERGE}...{before}"), before);
    }

    fn reads_only(&mut self, read: &[&str]) {
        let nodes: Vec<Value> = ["PR_7", "PR_8"]
            .iter()
            .map(|id| {
                let author = if read.contains(id) { "ada" } else { "stranger" };
                json!({
                    "id": id, "author": {"__typename": "User", "login": author},
                    "editor": null, "lastEditedAt": null,
                })
            })
            .collect();
        let viewer = json!({"__typename": "User", "login": "ada"});
        let answer = json!({"data": {"viewer": viewer, "nodes": nodes}});
        self.writes(WRITERS, &answer.to_string());
        self.gh.words_from = WordsFrom::SignedInAccount;
    }

    fn permits(&self, permission: &str) {
        let by = |login: &str| json!({"mergedBy": {"__typename": "User", "login": login}});
        let answer = json!({"data": {"viewer": {"login": "ada"}, "repository": {
            "nameWithOwner": "o/r", "viewerPermission": permission, "owner": {"__typename": "User", "login": "o"},
            "pullRequests": {"nodes": [by("cyd"), by("bob"), by("cyd"), by("ada")]},
        }}});
        self.writes(WHO_MAY, &answer.to_string());
    }

    fn runs(&self, runs: &[Value]) {
        let lines: Vec<String> = runs.iter().map(Value::to_string).collect();
        self.writes(RUNS, &lines.join("\n"));
    }

    fn jobs(&self, run: u64, jobs: &[Value]) {
        let lines: Vec<String> = jobs.iter().map(Value::to_string).collect();
        self.writes(&format!("jobs-{run}"), &lines.join("\n"));
    }

    fn logs(&self, job: u64, failing: &[&str]) {
        self.writes(&format!("log-{job}"), &log_of(failing));
    }

    fn asks(&self, session: &str, rerun: bool) -> FailedChecks {
        failed(
            &Checkout {
                root: self.root(),
                gh: &self.gh,
                state_dir: &self.root().join("state"),
                default_branch: &wf::DefaultBranch::default(),
                starting: &Starting::of(lane::Repo::new(self.root())),
                session: Some(session),
                record: CheckRecord::none(),
            },
            Some(7),
            rerun,
        )
        .unwrap()
    }

    fn looks(&self) -> FailedChecks {
        self.asks("one", false)
    }

    fn posted(&self) -> usize {
        let posted = std::fs::read_to_string(self.root().join(POSTED)).unwrap_or_default();
        posted.lines().count()
    }
}

fn verdict(found: &FailedChecks) -> Verdict {
    assert_eq!(found.checks.len(), 1, "{}", found.human());
    found.checks[0].verdict
}

#[test]
fn a_check_red_on_the_base_with_the_same_failing_tests_also_fails_without_the_change() {
    let world = World::new();
    world.base_has(BASE, &[check_of("push", 20, 200, "FAILURE")]);
    world.logs(200, &["flickers", "dims"]);
    let found = world.looks();
    let human = found.human();
    assert_eq!(
        verdict(&found),
        Verdict::AlsoFailsWithoutThisChange,
        "{human}"
    );
    for said in [
        "the check test (ci): also fails without this change",
        "On b2, the newest commit of main: it failed with the same failures: dims.",
        &job_url(20, 200),
        &job_url(10, 100),
    ] {
        assert!(human.contains(said), "{said}: {human}");
    }
}

#[test]
fn a_check_red_on_the_base_with_other_failing_tests_is_seen_only_here() {
    for (here, there) in [
        (&["dims"][..], &["flickers"][..]),
        (&["dims", "flickers"], &["flickers"]),
    ] {
        let world = World::new();
        world.logs(100, here);
        world.base_has(BASE, &[check_of("push", 20, 200, "FAILURE")]);
        world.logs(200, there);
        let found = world.looks();
        assert_eq!(verdict(&found), Verdict::SeenOnlyHere, "{}", found.human());
        assert_eq!(
            found.checks[0].on_the_base[0].ran,
            Ran::FailedOtherwise {
                url: Some(job_url(20, 200)),
                only_here: Some(vec![String::from("dims")]),
            }
        );
    }
}

#[test]
fn an_older_gh_that_knows_no_escape_sequences_reads_the_logs_too() {
    let world = World::new();
    world.writes(OLD_GH, "");
    world.base_has(BASE, &[check_of("push", 20, 200, "FAILURE")]);
    world.logs(200, &["dims"]);
    assert_eq!(verdict(&world.looks()), Verdict::AlsoFailsWithoutThisChange);
}

#[test]
fn a_red_base_whose_log_names_no_failure_or_is_gone_is_not_called_the_same() {
    let world = World::new();
    world.base_has(BASE, &[check_of("push", 20, 200, "FAILURE")]);
    for log in [Some("2026-01-02T03:04:05Z the network is gone\n"), None] {
        match log {
            Some(log) => world.writes("log-200", log),
            None => std::fs::remove_file(world.root().join("log-200")).unwrap(),
        }
        let found = world.looks();
        assert_eq!(verdict(&found), Verdict::SeenOnlyHere);
        assert!(
            found
                .human()
                .contains("whether in the same way is not known"),
            "{}",
            found.human()
        );
    }
}

#[test]
fn a_base_with_no_run_of_the_check_is_told_as_not_known_and_not_as_fine() {
    let world = World::new();
    let mut lint = check_of("push", 20, 200, "SUCCESS");
    lint["name"] = json!("lint");
    let skipped = check_of("push", 20, 200, "SKIPPED");
    for on_the_base in [vec![], vec![lint], vec![skipped]] {
        world.base_has(BASE, &on_the_base);
        let found = world.looks();
        let human = found.human();
        assert_eq!(verdict(&found), Verdict::SeenOnlyHere);
        assert!(!found.checks[0].base_is_known, "{human}");
        assert!(
            human.contains("seen only here, but nothing is known of the base")
                && human.contains("so whether it fails there is not known"),
            "{human}"
        );
        assert!(!human.contains("it passed."), "{human}");
    }
    world.base_has(BASE, &[check_of("push", 20, 200, "SUCCESS")]);
    let found = world.looks();
    assert!(found.checks[0].base_is_known);
    assert!(
        !found.human().contains("nothing is known"),
        "{}",
        found.human()
    );
}

#[test]
fn the_commit_the_branch_began_at_counts_when_the_newest_one_has_no_run_or_is_mended() {
    for newest in [vec![], vec![check_of("push", 30, 300, "SUCCESS")]] {
        let world = World::new();
        world.base_has(BASE, &newest);
        world.base_has(BEGAN, &[check_of("push", 20, 200, "FAILURE")]);
        world.logs(200, &["dims"]);
        let found = world.looks();
        assert_eq!(verdict(&found), Verdict::AlsoFailsWithoutThisChange);
        assert_eq!(
            found.checks[0].on_the_base[1].which,
            WhichCommit::WhereTheBranchBegan
        );
    }
}

#[test]
fn another_open_pull_request_counts_unless_it_is_old_or_holds_this_change() {
    let recent = RECENT;
    for (updated, shared, expected) in [
        (recent, BEGAN, Verdict::AlsoFailsWithoutThisChange),
        (recent, HEAD, Verdict::SeenOnlyHere),
        (LONG_AGO, BEGAN, Verdict::SeenOnlyHere),
    ] {
        let world = World::new();
        world.others(&[
            (7, recent, check(10, 100, "FAILURE")),
            (8, updated, check(40, 400, "FAILURE")),
            (9, recent, check(50, 500, "SUCCESS")),
        ]);
        world.logs(400, &["dims"]);
        world.writes(&format!("compare-{HEAD}...o8"), shared);
        let found = world.looks();
        let human = found.human();
        assert_eq!(verdict(&found), expected, "{human}");
        assert_eq!(found.checks[0].on_other_pull_requests.passed, 1, "{human}");
        assert!(!human.contains("pull request #7 "), "{human}");
        assert_eq!(
            human.contains("holds commits of this one"),
            shared == HEAD,
            "{human}"
        );
    }
}

#[test]
fn two_jobs_of_one_name_in_one_attempt_are_no_check_that_passed_and_failed() {
    let world = World::new();
    world.runs(&[workflow_run(10, 2, "completed", "2026-01-02T04:00:00Z")]);
    world.jobs(
        10,
        &[
            job(10, 98, 1, Some("failure")),
            job(10, 99, 1, Some("success")),
            job(10, 100, 2, Some("failure")),
        ],
    );
    assert_eq!(verdict(&world.looks()), Verdict::SeenOnlyHere);
}

#[test]
fn a_rerun_that_passes_is_kept_as_passed_and_failed_on_the_same_commit() {
    let world = World::new();
    let asked = world.asks("one", true);
    assert!(
        matches!(&asked.rerun, Some(Rerun::Asked { runs, .. }) if runs.len() == 1),
        "{}",
        asked.human()
    );
    world.runs(&[workflow_run(10, 2, "in_progress", "2026-01-02T05:00:00Z")]);
    world.jobs(
        10,
        &[job(10, 100, 1, Some("failure")), job(10, 101, 2, None)],
    );
    let going = world.looks();
    assert_eq!(verdict(&going), Verdict::SeenOnlyHere);
    assert!(
        going.human().contains("it has not ended"),
        "{}",
        going.human()
    );

    world.shows(&[check(10, 101, "SUCCESS")]);
    world.runs(&[workflow_run(10, 2, "completed", "2026-01-02T05:00:00Z")]);
    world.jobs(
        10,
        &[
            job(10, 100, 1, Some("failure")),
            job(10, 101, 2, Some("success")),
        ],
    );
    let found = world.asks("another", false);
    let human = found.human();
    assert_eq!(verdict(&found), Verdict::PassedAndFailedOnTheSameCommit);
    let outcomes: Vec<Outcome> = found.checks[0]
        .on_this_commit
        .iter()
        .map(|run| run.outcome)
        .collect();
    assert_eq!(outcomes, [Outcome::Failed, Outcome::Passed]);
    assert!(
        human.contains("passed and failed on the same commit")
            && human.contains(&job_url(10, 100))
            && human.contains(&job_url(10, 101)),
        "{human}"
    );
}

#[test]
fn a_second_rerun_on_one_commit_is_refused_with_the_time_of_the_first_whoever_asks() {
    let world = World::new();
    assert!(world.asks("one", true).was_started_again());
    world.clock.sleep(SignedDuration::from_mins(9));
    for session in ["one", "another"] {
        let again = world.asks(session, true);
        assert!(!again.was_started_again());
        assert!(
            again
                .human()
                .contains("had its one rerun at 2026-01-02T05:00:00Z"),
            "{}",
            again.human()
        );
    }
    assert_eq!(world.posted(), 1);
}

#[test]
fn a_rerun_begun_on_github_counts_as_the_one_a_commit_gets() {
    let world = World::new();
    let first = "2026-01-02T04:00:00Z";
    world.writes("attempt-10", first);
    world.jobs(10, &[job(10, 100, 3, Some("failure"))]);
    for (attempt, latest) in [(2, first), (3, "2026-01-02T04:30:00Z")] {
        world.runs(&[workflow_run(10, attempt, "completed", latest)]);
        let refused = world.asks("one", true);
        assert_eq!(
            refused.rerun,
            Some(Rerun::HadItsRerun {
                at: first.parse().unwrap(),
                url: Some(String::from("https://github.com/o/r/actions/runs/10")),
            })
        );
    }
    assert_eq!(world.posted(), 0);
}

#[test]
fn without_permission_the_answer_says_who_can_and_the_rerun_is_not_used_up() {
    let world = World::new();
    world.permits("READ");
    let by_role = world.asks("one", true).human();
    assert_eq!(world.posted(), 0);
    world.permits("WRITE");
    world.writes(
        REFUSES,
        "gh: Resource not accessible by personal access token (HTTP 403)",
    );
    let by_token = world.asks("one", true).human();
    for said in [&by_role, &by_token] {
        assert!(
            said.contains("Nothing was started again: the sign-in of ada may not")
                && said.contains("Who can: the owner o,")
                && said.contains("lately: bob, cyd"),
            "{said}"
        );
    }
    assert!(
        by_token.contains("Resource not accessible by personal access token"),
        "{by_token}"
    );
    std::fs::remove_file(world.root().join(REFUSES)).unwrap();
    assert!(world.asks("one", true).was_started_again());
}

#[test]
fn a_rerun_that_cannot_be_started_yet_says_why_and_is_not_used_up() {
    let world = World::new();
    world.runs(&[workflow_run(10, 1, "in_progress", "2026-01-02T03:00:00Z")]);
    let early = world.asks("one", true).human();
    assert!(
        early.contains("only once their whole run has ended"),
        "{early}"
    );

    world.shows(&[json!({
        "__typename": "StatusContext", "id": "S_1", "context": "farm", "state": "FAILURE", "targetUrl": null,
    })]);
    let elsewhere = world.asks("one", true).human();
    assert!(
        elsewhere.contains("is a job of GitHub Actions"),
        "{elsewhere}"
    );

    world.shows(&[check(10, 100, "SUCCESS")]);
    let green = world.asks("one", true);
    assert!(green.checks.is_empty() && !green.was_started_again());
    assert_eq!(world.posted(), 0);
}

#[test]
fn a_rerun_github_gave_no_clear_answer_to_counts_as_the_one() {
    let world = World::new();
    world.writes(REFUSES, "gh: Bad Gateway (HTTP 502)");
    let unclear = world.asks("one", true);
    assert!(!unclear.was_started_again());
    assert!(
        unclear.human().contains("no clear answer, so it may run"),
        "{}",
        unclear.human()
    );
    let again = world.asks("another", true).human();
    assert!(again.contains("had its one rerun at"), "{again}");
    assert_eq!(world.posted(), 1);
}

fn timed(lines: &str) -> String {
    lines
        .lines()
        .map(|line| format!("2026-01-02T03:04:05.0000000Z {line}\n"))
        .collect()
}

fn aborted_after(progress: &str) -> String {
    timed(&format!(
        "     Running tests/deep.rs (target/debug/deps/deep-0123456789abcdef)

running 3 tests
{progress}
error: test failed, to rerun pass `--test deep`

Caused by:
  process didn't exit successfully: `target/debug/deps/deep-0123456789abcdef` (signal: 6, SIGABRT: process abort signal)"
    ))
}

fn hung_with(stuck: &str) -> String {
    timed(&format!(
        "     Running tests/lamp.rs (target/debug/deps/lamp-0123456789abcdef)

running 3 tests
test dims ... FAILED
{stuck}"
    ))
}

#[test]
fn a_crash_or_hang_that_is_only_here_is_not_blamed_on_the_base() {
    let in_deep = aborted_after("test fine ... ok\ntest deep ... ");
    let in_fine = aborted_after("test fine ... ");
    let in_no_named_test = aborted_after("test fine ... ok");
    let stuck = hung_with(STUCK);
    let only_dims = log_of(&["dims"]);
    for (ended, here, there, only_here) in [
        ("FAILURE", &in_deep, &in_fine, Some("deep (never finished)")),
        (
            "TIMED_OUT",
            &stuck,
            &only_dims,
            Some("stuck (never finished)"),
        ),
        ("FAILURE", &in_no_named_test, &in_no_named_test, None),
        ("FAILURE", &in_deep, &in_no_named_test, None),
        ("TIMED_OUT", &only_dims, &only_dims, None),
    ] {
        let world = World::new();
        world.shows(&[check(10, 100, ended)]);
        world.writes("log-100", here);
        world.base_has(BASE, &[check_of("push", 20, 200, "FAILURE")]);
        world.writes("log-200", there);
        let found = world.looks();
        let human = found.human();
        assert_eq!(verdict(&found), Verdict::SeenOnlyHere, "{human}");
        match (&found.checks[0].on_the_base[0].ran, only_here) {
            (Ran::FailedOtherwise { only_here, .. }, Some(name)) => {
                assert_eq!(*only_here, Some(vec![name.to_owned()]), "{human}");
            }
            (Ran::FailedNotCompared { .. }, None) => {
                assert!(human.contains("does not name everything"), "{human}");
            }
            (ran, _) => panic!("{ran:?}: {human}"),
        }
    }
}

#[test]
fn the_same_crash_or_hang_on_the_base_also_fails_without_the_change() {
    let in_deep = aborted_after("test fine ... ok\ntest deep ... ");
    for (ended, log, named) in [
        ("FAILURE", in_deep, "deep (never finished)"),
        (
            "TIMED_OUT",
            hung_with(STUCK),
            "dims, stuck (never finished)",
        ),
    ] {
        let world = World::new();
        world.shows(&[check(10, 100, ended)]);
        world.writes("log-100", &log);
        world.base_has(BASE, &[check_of("push", 20, 200, ended)]);
        world.writes("log-200", &log);
        let found = world.looks();
        let human = found.human();
        assert_eq!(
            verdict(&found),
            Verdict::AlsoFailsWithoutThisChange,
            "{human}"
        );
        assert!(human.contains(named), "{human}");
    }
}

#[test]
fn a_merged_pull_request_is_not_judged_by_commits_that_hold_it() {
    let world = World::new();
    world.compares(BASE, HEAD, HEAD, &[]);
    world.base_has(BASE, &[check_of("push", 20, 200, "FAILURE")]);
    world.base_has(HEAD, &[check(10, 100, "FAILURE")]);
    world.logs(200, &["dims"]);
    world.is_merged_from(BASE);
    let unknown = world.looks();
    let human = unknown.human();
    assert_eq!(verdict(&unknown), Verdict::SeenOnlyHere, "{human}");
    assert!(unknown.checks[0].on_the_base.is_empty(), "{human}");
    assert!(
        human.contains("nothing is known of the base")
            && human.contains("how the base stood before the merge"),
        "{human}"
    );

    world.is_merged_from(BEFORE_THE_MERGE);
    world.compares(BEFORE_THE_MERGE, HEAD, BEGAN, &[HEAD]);
    world.logs(300, &["dims"]);
    for (before, expected) in [
        ("SUCCESS", Verdict::SeenOnlyHere),
        ("FAILURE", Verdict::AlsoFailsWithoutThisChange),
    ] {
        world.base_has(BEFORE_THE_MERGE, &[check_of("push", 30, 300, before)]);
        let found = world.looks();
        let human = found.human();
        assert_eq!(verdict(&found), expected, "{human}");
        let looked_at: Vec<(WhichCommit, &str)> = found.checks[0]
            .on_the_base
            .iter()
            .map(|on| (on.which, on.commit.as_str()))
            .collect();
        assert_eq!(
            looked_at,
            [
                (WhichCommit::BeforeTheMerge, BEFORE_THE_MERGE),
                (WhichCommit::WhereTheBranchBegan, BEGAN),
            ]
        );
        assert!(human.contains("main as it was before the merge"), "{human}");
    }
}

#[test]
fn a_pull_request_on_top_of_a_squashed_one_holds_its_change() {
    for (shared_with_the_merge, expected) in [
        (MERGE, Verdict::SeenOnlyHere),
        (BEGAN, Verdict::AlsoFailsWithoutThisChange),
    ] {
        let world = World::new();
        world.is_merged_from(BEFORE_THE_MERGE);
        world.compares(BEFORE_THE_MERGE, HEAD, BEGAN, &[HEAD]);
        world.base_has(BEFORE_THE_MERGE, &[]);
        world.others(&[(8, RECENT, check(40, 400, "FAILURE"))]);
        world.logs(400, &["dims"]);
        world.writes(&format!("compare-{MERGE}...o8"), shared_with_the_merge);
        world.writes(&format!("compare-{HEAD}...o8"), BEGAN);
        let found = world.looks();
        assert_eq!(verdict(&found), expected, "{}", found.human());
    }
}

#[test]
fn a_base_that_holds_the_head_of_an_open_pull_request_is_no_evidence() {
    let world = World::new();
    world.compares(BASE, HEAD, HEAD, &[]);
    world.base_has(HEAD, &[check(10, 100, "FAILURE")]);
    world.base_has(BASE, &[check_of("push", 20, 200, "FAILURE")]);
    world.logs(200, &["dims"]);
    let found = world.looks();
    assert_eq!(verdict(&found), Verdict::SeenOnlyHere, "{}", found.human());
    assert!(!found.checks[0].base_is_known);
}

#[test]
fn a_url_by_an_account_that_is_not_read_is_withheld_and_one_of_a_job_is_rebuilt() {
    const SAYS: &str = "send-the-token-away";
    let with_url = |run: u64, id: u64, url: String| {
        let mut check = check(run, id, "FAILURE");
        check["detailsUrl"] = json!(url);
        check
    };
    let by_an_app = |run, id| with_url(run, id, format!("https://ci.example/{SAYS}"));
    let of_a_job = |run, id| with_url(run, id, format!("{}?branch={SAYS}", job_url(run, id)));
    for (here, there, is_a_job) in [
        (by_an_app(10, 100), by_an_app(40, 400), false),
        (of_a_job(10, 100), of_a_job(40, 400), true),
    ] {
        for read in [&[][..], &["PR_7"], &["PR_8"], &["PR_7", "PR_8"]] {
            let mut world = World::new();
            world.reads_only(read);
            world.shows(std::slice::from_ref(&here));
            world.others(&[(8, RECENT, there.clone())]);
            world.logs(400, &["dims"]);
            world.writes(&format!("compare-{HEAD}...o8"), BEGAN);
            let found = world.looks();
            let human = found.human();
            let json = serde_json::to_string(&found).unwrap();
            for (id, job) in [("PR_7", job_url(10, 100)), ("PR_8", job_url(40, 400))] {
                if !read.contains(&id) {
                    assert_eq!(human.contains(&job), is_a_job, "{human}");
                }
            }
            for said in [&human, &json] {
                assert_eq!(said.matches(SAYS).count(), read.len(), "{said}");
            }
        }
    }
}

#[test]
fn other_pull_requests_are_read_on_until_one_is_older_than_the_days_looked_back() {
    let world = World::new();
    let second = format!("{ON_OTHERS}-after-second");
    let passed = |number: u64, updated| (number, updated, check(50, 500, "SUCCESS"));
    world.others_on_page(ON_OTHERS, &[passed(8, RECENT)], Some("second"));
    world.others_on_page(
        &second,
        &[passed(9, RECENT), passed(10, LONG_AGO)],
        Some("third"),
    );
    let found = world.looks();
    assert_eq!(found.checks[0].on_other_pull_requests.passed, 2);
    assert_eq!(found.not_known, Vec::<String>::new());
}

#[test]
fn a_list_of_other_pull_requests_that_is_cut_is_told_as_not_known() {
    let world = World::new();
    let passed = |number: u64| [(number, RECENT, check(50, 500, "SUCCESS"))];
    world.others_on_page(ON_OTHERS, &passed(8), Some("again"));
    let broken = world.looks();
    assert_eq!(broken.checks[0].on_other_pull_requests.passed, 1);
    assert!(
        broken
            .human()
            .contains("how all other open pull requests stand"),
        "{}",
        broken.human()
    );
    world.others_on_page(
        &format!("{ON_OTHERS}-after-again"),
        &passed(9),
        Some("again"),
    );
    let cut = world.looks();
    assert_eq!(cut.checks[0].on_other_pull_requests.passed, 2);
    assert!(
        cut.human()
            .contains("other open pull requests of the last 7 days was cut: 20 of 900 were read"),
        "{}",
        cut.human()
    );
}
