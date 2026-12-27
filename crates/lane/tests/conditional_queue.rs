#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Backoff, Clock, Gh, IssueListing, IssueQueue, Issues, WordsFrom};
use serde_json::{Value, json};
use support::Harness;
use tracker::{NewFence, Outside, Tracker};

const QUEUE: IssueQueue = IssueQueue {
    kind: "issue",
    label: "ready",
    repository: |_| Ok("o/r".to_owned()),
    prerequisites: Some(|body| body.parse().into_iter().collect()),
    holds: None,
};

struct World {
    harness: Harness,
    gh: Gh,
}

impl World {
    fn new() -> Self {
        let harness = Harness::new();
        let dir = harness.dir.path();
        let program = dir.join("gh");
        os::write_program(&program, r#"#!/bin/sh
echo "$*" >> calls
case "$1 $2" in
    'api graphql')
        case "$*" in
            *closingIssuesReferences*) cat links ;;
            *) cat records ;;
        esac ;;
    'api user')
        if ! test -f login; then echo 'gh: Resource not accessible by integration (HTTP 403)' >&2; exit 1; fi
        cat login ;;
    'issue list') cat list ;;
    'issue view') cat prerequisite ;;
    'api repos/o/r/issues?'*)
        case "$2" in
            *since=*) cat changes ;;
            *)
                if test -f replace; then
                    mv replace token
                    echo other > login
                    echo 'gh: Bad credentials (HTTP 401)' >&2
                    exit 1
                fi
                tag=$(cat tag)
                if test "$tag" = unavailable; then
                    printf 'HTTP/2.0 503 Service Unavailable\r\n\r\n'
                    echo 'gh: HTTP 503' >&2
                    exit 1
                fi
                case "$*" in
                    *"If-None-Match: W/\"$tag\""*) printf 'HTTP/2.0 304 Not Modified\r\n\r\n'; echo 'gh: HTTP 304' >&2; exit 1 ;;
                    *) printf 'HTTP/2.0 200 OK\r\nETag: W/"%s"\r\n\r\n[{"updated_at":"2026-01-02T03:04:05Z"}]\n' "$tag" ;;
                esac ;;
        esac ;;
    *) exit 1 ;;
esac
"#).unwrap();
        let gh = Gh {
            program,
            words_from: WordsFrom::SignedInAccount,
            backoff: Backoff {
                file: Some(dir.join("github.json")),
                ..Backoff::default()
            },
            ..Gh::on(harness.clock.clone())
        };
        let world = Self { harness, gh };
        world.write("tag", "first");
        world.write("list", json!([{"number":1,"state":"OPEN","title":"one"},{"number":2,"state":"OPEN","title":"two"}]));
        world.write("prerequisite", json!({"state":"OPEN"}));
        world.records("OPEN", true);
        world
    }

    fn write(&self, name: &str, value: impl ToString) {
        std::fs::write(self.harness.dir.path().join(name), value.to_string()).unwrap();
    }

    fn records(&self, blocker: &str, labelled: bool) {
        let account = |login| json!({"login":login,"__typename":"User"});
        let record = |number, author, body, blockers: Vec<Value>| {
            json!({
                "number":number, "state":"OPEN", "title":format!("issue {number}"), "body":body,
                "author":account(author), "editor":null,"lastEditedAt":null,
                "labels":{"nodes": if number == 1 && !labelled {vec![]} else {vec![json!({"name":"ready"})]}},
                "blockedBy":{"totalCount":blockers.len(),"nodes":blockers}
            })
        };
        let native = json!({"repository":{"nameWithOwner":"o/r"},"number":7,"state":blocker,"stateReason":"COMPLETED"});
        self.write(
            "records",
            json!({"data":{"viewer":account("keeper"),"repository":{
                "i1": record(1,"keeper","",vec![native]),
                "i2": record(2,"someone","8",vec![]),
                "i3": record(3,"keeper","",vec![])
            }}}),
        );
    }

    fn issues(&self) -> Issues {
        Issues::new(&self.gh, self.harness.dir.path(), "o/r")
    }

    fn pull(&self, state: &str) {
        let mut records: Value = serde_json::from_slice(
            &std::fs::read(self.harness.dir.path().join("records")).unwrap(),
        )
        .unwrap();
        records["data"]["repository"]["i1"]["closedByPullRequestsReferences"] = json!({
            "nodes":[{"number":4,"state":state,"headRefName":"topic","isCrossRepository":false,"repository":{"nameWithOwner":"o/r"}}]
        });
        self.write("records", records);
        self.write("changes", json!([[{"number":4,"state":state.to_ascii_lowercase(),"labels":[{"name":"ready"}],"pull_request":{}}]]));
    }

    fn listing(&self) -> IssueListing {
        QUEUE
            .listing(
                &self.issues(),
                &self.harness.store(),
                self.harness.clock.now(),
            )
            .unwrap()
    }

    fn calls(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.harness.dir.path().join("calls")).unwrap();
        self.write("calls", "");
        calls.lines().map(str::to_owned).collect()
    }
}

#[test]
fn ten_idle_looks_confirm_everything_once_each_but_cannot_postpone_the_full_read() {
    let world = World::new();
    let first = world.listing();
    assert_eq!(first.graph[&1], [7].into());
    assert_eq!(first.graph[&2], [8].into());
    assert!(first.factory_holds.contains_key(&2));
    let initial = world.calls();
    assert_eq!(
        initial
            .iter()
            .filter(|call| call.starts_with("api graphql"))
            .count(),
        1
    );
    for _ in 0..10 {
        world.harness.clock.advance(SignedDuration::from_secs(59));
        let again = world.listing();
        assert_eq!(again.graph, first.graph);
        assert_eq!(again.factory_holds, first.factory_holds);
        assert_eq!(again.open, first.open);
    }
    let calls = world.calls();
    assert_eq!(
        calls.len(),
        10,
        "reuse the entire listing including prerequisites on a 304: {calls:?}"
    );
    for call in calls {
        for part in [
            "state=all",
            "sort=updated",
            "direction=desc",
            "per_page=1",
            "--include",
            "If-None-Match: W/\"first\"",
        ] {
            assert!(call.contains(part), "{call}");
        }
        assert!(
            !call.contains("label"),
            "check unlabelled blockers too: {call}"
        );
    }
    world.harness.clock.advance(SignedDuration::from_secs(10));
    world.records("CLOSED", true);
    assert!(world.listing().graph[&1].is_empty());
    let calls = world.calls();
    for part in ["If-None-Match", "issue list", "api graphql", "issue view 8"] {
        assert!(
            calls.iter().any(|call| call.contains(part)),
            "read everything after ten minutes: {calls:?}"
        );
    }
}

#[test]
fn an_unchanged_queue_keeps_who_has_each_issue_and_lets_go_of_one_claimed_here() {
    let mut world = World::new();
    world.gh.respect_assignees = true;
    let mut records: Value =
        serde_json::from_slice(&std::fs::read(world.harness.dir.path().join("records")).unwrap())
            .unwrap();
    for issue in ["i1", "i2"] {
        records["data"]["repository"][issue]["assignees"] =
            json!({"nodes":[{"login":"colleague"}]});
    }
    world.write("records", records);
    let elsewhere =
        |world: &World| -> Vec<u64> { world.listing().assigned_elsewhere.into_keys().collect() };
    assert_eq!(elsewhere(&world), [1, 2]);
    world.calls();
    assert_eq!(elsewhere(&world), [1, 2]);
    let issue = Outside {
        payload: Some(json!({"repo":"o/r","number":1})),
        ..Outside::new("github:o/r#1", "one", "issue")
    };
    let fence = NewFence {
        repo: "o/r".to_owned(),
        issue: 1,
        claim: "0123456789abcdef0123456789abcdef01234567".to_owned(),
    };
    let claimed = Tracker::new(&mut world.harness.store()).claim_outside_fenced(
        "lane-1",
        SignedDuration::from_mins(5),
        world.harness.clock.now(),
        &issue,
        &fence,
    );
    claimed.unwrap().unwrap();
    assert_eq!(
        elsewhere(&world),
        [2],
        "a claim here changes nothing on GitHub"
    );
    let calls = world.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls.iter().all(|call| call.contains("If-None-Match")));
    world.gh.respect_assignees = false;
    assert_eq!(elsewhere(&world), Vec::<u64>::new());
}

#[test]
fn a_changed_unlabelled_blocker_refreshes_only_its_dependents_and_newly_labelled_issues_join() {
    let world = World::new();
    world.listing();
    world.calls();
    world.records("CLOSED", true);
    world.write("tag", "second");
    world.write("changes", json!([[{"number":9,"labels":[]},{"number":4,"labels":[{"name":"ready"}],"pull_request":{}}],[{"number":7,"labels":[]},{"number":3,"labels":[{"name":"ready"}]}]]));
    let changed = world.listing();
    assert!(changed.graph[&1].is_empty());
    assert!(changed.graph.contains_key(&3));
    assert_eq!(changed.graph[&2], [8].into());
    let calls = world.calls();
    assert_eq!(
        calls.len(),
        3,
        "probe, page through updates and read only affected details: {calls:?}"
    );
    for part in ["state=all", "since=", "--paginate"] {
        assert!(calls[1].contains(part), "{calls:?}");
    }
    assert!(!calls[1].contains("label"));
    for n in [1, 3] {
        assert!(calls[2].contains(&format!("i{n}:issue(")));
    }
    for n in [2, 4, 7, 9] {
        assert!(!calls[2].contains(&format!("i{n}:issue(")));
    }
    assert!(!calls[2].contains("--cache"));
    world.records("OPEN", true);
    world.write("tag", "third");
    world.write("changes", json!([[{"number":7,"labels":[]}]]));
    assert_eq!(
        world.listing().graph[&1],
        [7].into(),
        "keep completed dependencies for reopening"
    );
    world.records("OPEN", false);
    world.write("tag", "fourth");
    world.write(
        "prerequisite",
        json!({"state":"CLOSED","stateReason":"COMPLETED"}),
    );
    world.write(
        "changes",
        json!([[{"number":1,"labels":[]},{"number":8,"labels":[]}]]),
    );
    let changed = world.listing();
    assert!(!changed.graph.contains_key(&1));
    assert!(changed.graph[&2].is_empty());
}

#[test]
fn closing_only_the_pull_request_removes_it_from_the_next_listing() {
    let world = World::new();
    world.pull("OPEN");
    assert_eq!(world.listing().pull_requests[0].number, 4);
    world.calls();
    world.pull("CLOSED");
    world.write("tag", "second");
    assert!(
        world.listing().pull_requests.is_empty(),
        "refresh the issue that named the closed pull request"
    );
    let calls = world.calls();
    assert_eq!(
        calls.len(),
        3,
        "only the probe, changes and affected issue: {calls:?}"
    );
    assert!(calls[2].contains("i1:issue("));
    assert!(!calls[2].contains("i2:issue(") && !calls[2].contains("i4:issue("));
    assert!(world.listing().pull_requests.is_empty());
    assert_eq!(
        world.calls().len(),
        1,
        "save the removal alongside the new tag"
    );
}

#[test]
fn opening_and_reopening_a_pull_request_refreshes_only_its_linked_queue_issue() {
    let world = World::new();
    assert!(world.listing().pull_requests.is_empty());
    world.write(
        "links",
        json!({"data":{"repository":{"p4":{"closingIssuesReferences":{
            "totalCount":3,"nodes":[
                {"number":1,"repository":{"nameWithOwner":"O/R"}},
                {"number":2,"repository":{"nameWithOwner":"o/elsewhere"}},
                {"number":9,"repository":{"nameWithOwner":"o/r"}}
            ]
        }}}}}),
    );
    for tag in ["opened", "reopened"] {
        world.calls();
        world.pull("OPEN");
        world.write("tag", tag);
        let listing = world.listing();
        assert_eq!(
            listing.pull_requests.len(),
            1,
            "find the new link even if only the pull request changed"
        );
        assert_eq!(listing.pull_requests[0].issue, 1);
        let calls = world.calls();
        assert_eq!(
            calls.len(),
            4,
            "probe, changes, links and affected issue: {calls:?}"
        );
        assert!(calls[2].contains("p4:pullRequest(number:4)"));
        assert!(calls[3].contains("i1:issue("));
        for n in [2, 4, 9] {
            assert!(!calls[3].contains(&format!("i{n}:issue(")), "{calls:?}");
        }
        world.pull("CLOSED");
        world.write("tag", "closed");
        assert!(world.listing().pull_requests.is_empty());
    }
}

#[test]
fn a_cut_short_list_of_closing_links_cannot_hide_an_open_pull_request() {
    let world = World::new();
    world.listing();
    world.calls();
    world.pull("OPEN");
    world.write("tag", "opened");
    world.write(
        "links",
        json!({"data":{"repository":{"p4":{"closingIssuesReferences":{
            "totalCount":101,"nodes":[]
        }}}}}),
    );
    assert_eq!(world.listing().pull_requests[0].number, 4);
    let calls = world.calls();
    assert!(
        calls[3].contains("i1:issue(") && calls[3].contains("i2:issue("),
        "refresh the known issues when GitHub omits some links: {calls:?}"
    );
}

#[test]
fn status_uses_the_last_confirmation_and_hides_the_same_text_as_the_lane() {
    let world = World::new();
    world.listing();
    world.calls();
    world.harness.clock.advance(SignedDuration::from_mins(4));
    let shown = QUEUE
        .listed_to_show(&world.issues(), SignedDuration::from_mins(5))
        .unwrap();
    assert_eq!(shown.at, world.harness.clock.now());
    assert_eq!(shown.issues[1].title, lane::TITLE_LEFT_OUT);
    assert!(shown.issues.iter().all(|issue| issue.body.is_empty()));
    assert_eq!(world.calls().len(), 1);
    assert!(QUEUE.verify(&world.issues(), 1).is_err());
    let calls = world.calls();
    assert!(
        calls[0].contains("api graphql") && !calls[0].contains("--cache"),
        "always verify afresh: {calls:?}"
    );
}

#[test]
fn another_sign_in_never_sends_the_first_accounts_tag() {
    let mut world = World::new();
    let token_file = world.harness.dir.path().join("token");
    world.gh.token_command = Some(vec!["cat".into(), token_file.display().to_string()]);
    for (token, login) in [("one-token", "keeper"), ("another-token", "other")] {
        world.write("login", login);
        world.write("token", token);
        world.listing();
        let calls = world.calls();
        assert!(
            !calls.iter().any(|call| call.contains("If-None-Match")),
            "{calls:?}"
        );
        assert!(calls.iter().any(|call| call.starts_with("issue list")));
        world.listing();
        let idle = world.calls();
        assert_eq!(idle.len(), 1, "reuse a stable sign-in: {idle:?}");
        assert!(idle[0].contains("If-None-Match"));
    }
}

#[test]
fn retrying_a_refused_probe_checks_the_replacement_before_sending_a_tag() {
    let mut world = World::new();
    let dir = world.harness.dir.path();
    world.gh.token_command = Some(vec!["cat".into(), dir.join("token").display().to_string()]);
    world.write("login", "keeper");
    world.write("token", "one-token");
    world.listing();
    world.calls();
    world.write("replace", "another-token");
    world.listing();
    let calls = world.calls();
    assert!(calls[0].contains("If-None-Match"));
    assert_eq!(calls[1], "api user --jq .login");
    assert!(
        calls[2].contains("--include") && !calls[2].contains("If-None-Match"),
        "never retry with the previous account's tag: {calls:?}"
    );
    let login = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.contains("queue-login-") && name.ends_with(".json")
        })
        .unwrap();
    let saved = std::fs::read_to_string(login).unwrap();
    assert!(
        saved.contains("other") && !saved.contains("another-token"),
        "share only the login and a fingerprint"
    );
}

#[test]
fn a_fresh_token_for_the_same_login_reuses_one_queue() {
    let world = World::new();
    world.write("login", "keeper");
    idle_with_fresh_tokens(world, false);
}

#[test]
fn an_app_that_cannot_read_user_reuses_the_graphql_login_on_idle_looks() {
    idle_with_fresh_tokens(World::new(), true);
}

fn idle_with_fresh_tokens(mut world: World, needs_viewer: bool) {
    world.gh.token_command = Some(vec![
        "sh".into(),
        "-c".into(),
        "echo synthetic-token-$$".into(),
    ]);
    world.listing();
    let initial = world.calls();
    assert_eq!(initial[0], "api user --jq .login");
    assert_eq!(
        initial
            .iter()
            .filter(|call| call.contains("SignedInAccount"))
            .count(),
        usize::from(needs_viewer)
    );
    let files = || std::fs::read_dir(world.harness.dir.path()).unwrap().count();
    let before = files();
    for _ in 0..10 {
        world.harness.clock.advance(SignedDuration::from_secs(5));
        world.listing();
        assert_eq!(
            world.calls(),
            [
                r#"api repos/o/r/issues?state=all&sort=updated&direction=desc&per_page=1 --include -H If-None-Match: W/"first""#
            ],
            "share the login so each idle look makes only the conditional request"
        );
    }
    assert_eq!(
        files(),
        before,
        "keep one queue and lock across token renewals"
    );
    world.harness.clock.advance(SignedDuration::from_secs(10));
    world.write("login", "other");
    world.listing();
    let calls = world.calls();
    assert_eq!(
        calls[0], "api user --jq .login",
        "recheck a rotating token command after one minute"
    );
    assert!(
        !calls.iter().any(|call| call.contains("If-None-Match")),
        "keep the new account separate: {calls:?}"
    );
}

#[test]
fn unrelated_changes_advance_the_tag_without_refreshing_details() {
    let world = World::new();
    world.listing();
    world.calls();
    world.write("tag", "second");
    world.write("changes", json!([[{"number":99,"labels":[]}]]));
    world.listing();
    let calls = world.calls();
    assert_eq!(calls.len(), 2, "just the probe and the changes: {calls:?}");
    world.listing();
    let calls = world.calls();
    assert_eq!(
        calls.len(),
        1,
        "the next probe must use the new tag: {calls:?}"
    );
    assert!(calls[0].contains("If-None-Match: W/\"second\""));
}

#[test]
fn an_unanswered_probe_cannot_confirm_the_listing() {
    let world = World::new();
    world.listing();
    world.calls();
    world.write("tag", "unavailable");
    let shown = QUEUE.listed_to_show(&world.issues(), SignedDuration::from_mins(5));
    assert!(
        shown.unwrap_err().to_string().contains("HTTP 503"),
        "keep the failure for any HTTP status other than 304"
    );
    assert_eq!(
        world.calls().len(),
        1,
        "leave a server outage to the usual backoff"
    );
}

#[test]
fn a_failed_detail_read_cannot_confirm_a_change() {
    let world = World::new();
    world.listing();
    world.write("tag", "second");
    world.write("changes", json!([[{"number":7,"labels":[]}]]));
    world.write("records", "{}");
    assert!(
        QUEUE
            .listing(
                &world.issues(),
                &world.harness.store(),
                world.harness.clock.now()
            )
            .is_err()
    );
    world.calls();
    world.records("CLOSED", true);
    assert!(world.listing().graph[&1].is_empty());
    let calls = world.calls();
    assert!(
        calls[0].contains("If-None-Match: W/\"first\""),
        "retry from the last successful read: {calls:?}"
    );
}

#[test]
fn a_prerequisite_github_could_not_verify_is_retried_on_the_next_look() {
    let world = World::new();
    world.write("prerequisite", "unreadable");
    assert!(world.listing().holds.contains_key(&2));
    world.write("prerequisite", json!({"state":"OPEN"}));
    assert_eq!(world.listing().graph[&2], [8].into());
}

#[test]
fn an_unreadable_prerequisite_costs_only_its_own_retry_on_idle_looks() {
    let world = World::new();
    world.write("prerequisite", "unreadable");
    assert!(world.listing().holds.contains_key(&2));
    world.calls();
    for _ in 0..4 {
        world.harness.clock.advance(SignedDuration::from_secs(20));
        let listing = world.listing();
        assert!(listing.holds.contains_key(&2));
        assert_eq!(listing.graph[&1], [7].into());
        let calls = world.calls();
        assert_eq!(
            calls.len(),
            2,
            "reuse the listing and records, retry just the missing view: {calls:?}"
        );
        assert!(calls[0].contains("If-None-Match"));
        assert!(calls[1].starts_with("issue view 8"));
    }
    world.write("prerequisite", json!({"state":"OPEN"}));
    assert_eq!(world.listing().graph[&2], [8].into());
    world.calls();
    let again = world.listing();
    assert!(!again.holds.contains_key(&2));
    assert_eq!(again.graph[&2], [8].into());
    assert_eq!(world.calls().len(), 1, "save the verified prerequisite");
}

#[test]
fn a_listing_for_status_alone_can_refresh_titles_but_cannot_clear_a_blocker_for_a_lane() {
    let world = World::new();
    let show = || {
        QUEUE
            .listed_to_show(&world.issues(), SignedDuration::from_mins(5))
            .unwrap()
    };
    assert_eq!(show().issues[1].title, lane::TITLE_LEFT_OUT);
    world.calls();
    world.harness.clock.advance(SignedDuration::from_mins(2));
    assert_eq!(show().at, world.harness.clock.now());
    assert_eq!(world.calls().len(), 1);
    world.write("tag", "second");
    world.write(
        "changes",
        json!([[{"number":3,"labels":[{"name":"ready"}]}]]),
    );
    assert_eq!(show().issues.len(), 3);
    assert_eq!(world.calls().len(), 3);
    assert_eq!(world.listing().graph[&1], [7].into());
}
