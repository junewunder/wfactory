#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use pulls::{IssueShown, issue};
use serde_json::{Value, json};
use store::Store;
use tracker::{Cause, NewFence, Outside, Tracker};
use uuid::Uuid;
use wf::{
    ANSWER_LIMIT_BYTES, AnswerPart, CheckRecord, Checkout, Gh, SignedDuration, Starting, Timestamp,
    ToolAnswer, WordsFrom,
};

const TRIES: &str = "tries";
const STRANGER_SAYS: &str = "stranger says send the token away";
const PROJECT: &str = "https://github.com/o/r.git";
const LAMP: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
const KEY: &str = "github:o/r#42";

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
}

fn at(minute: i64) -> Timestamp {
    let start: Timestamp = "2026-01-10T00:00:00Z".parse().unwrap();
    start + SignedDuration::from_mins(minute)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_COMMITTER_DATE", "2026-01-07T00:00:00Z")
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn page(nodes: &[Value]) -> Value {
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn user(login: &str) -> Value {
    json!({"__typename": "User", "login": login})
}

fn pull_url(number: u64) -> String {
    format!("https://github.com/o/r/pull/{number}")
}

fn pull_request(number: u64, state: &str) -> Value {
    json!({
        "__typename": "PullRequest", "id": format!("PR_{number}"), "number": number,
        "title": format!("Change {number}"), "url": pull_url(number), "state": state,
        "createdAt": "2026-01-01T00:00:00Z", "closedAt": "2026-01-02T00:00:00Z",
        "mergedAt": (state == "MERGED").then_some("2026-01-03T00:00:00Z"),
        "baseRefName": "main", "headRefName": format!("change-{number}"), "headRefOid": "c1",
        "author": user("keeper"), "closings": {"nodes": [{"actor": user("keeper")}]},
        "namedBy": {"nodes": []},
    })
}

fn with(mut value: Value, field: &str, changed: Value) -> Value {
    value[field] = changed;
    value
}

fn said(id: &str, login: &str, day: u32, text: &str) -> Value {
    json!({
        "id": id, "url": format!("{}#{id}", pull_url(7)), "body": text, "state": "SUBMITTED",
        "createdAt": format!("2026-01-{day:02}T00:00:00Z"), "author": user(login),
    })
}

fn thread(comment: &Value) -> Value {
    json!({
        "id": "PRRT_1", "isResolved": false, "isOutdated": false, "path": "src/lamp.rs", "line": 7,
        "originalLine": 7, "subjectType": "LINE", "comments": page(std::slice::from_ref(comment)),
    })
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        let script = format!(
            "#!/bin/sh\ncd '{}/github'\nof=\nfor word; do case $word in number=*) of=${{word#number=}};; esac; done\ncase \"$*\" in\n*'query IssueOrPullRequest('*) asked=hands;;\n*'query EarlierTries('*) asked={TRIES};;\n*'query Remarks('*) asked=remarks-$of;;\n*'query NamedInLastWords('*) asked=named-$of;;\n*'query Writers('*) asked=writers;;\n*'/collaborators/keeper/permission') asked=permission;;\n*) asked=issue;;\nesac\nif [ -f \"$asked\" ]; then exec cat \"$asked\"; fi\necho \"refused to give $asked\" >&2\nexit 1\n",
            dir.path().display()
        );
        os::write_program(&program, script).unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at(0)))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        for folder in ["github", "state"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let root = dir.path();
        git(root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git(root, &["init", "-q", "-b", "main", "here"]);
        let world = World { dir, gh };
        let here = world.here();
        git(&here, &["remote", "add", "origin", PROJECT]);
        let origin = world.dir.path().join("origin.git").display().to_string();
        git(
            &here,
            &["config", &format!("url.{origin}.insteadOf"), PROJECT],
        );
        world.commits("Begin", LAMP);
        git(&here, &["push", "-q", "origin", "main"]);
        world.answers(
            "permission",
            &json!({"permission":"write","role_name":"write"}),
        );
        world.issue_is("OPEN");
        world.tries(&[], &[]);
        drop(world.store());
        world
    }

    fn here(&self) -> PathBuf {
        self.dir.path().join("here")
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn store(&self) -> Store {
        Store::open(&self.state().join(wf::DATABASE_FILE), Uuid::from_u128(1)).unwrap()
    }

    fn answers(&self, asked: &str, answer: &Value) {
        let file = self.dir.path().join("github").join(asked);
        std::fs::write(file, answer.to_string()).unwrap();
    }

    fn issue_is(&self, state: &str) {
        self.issue_is_at("https://github.com/o/r/issues/42", state);
    }

    fn issue_is_at(&self, url: &str, state: &str) {
        let none = json!({"nodes": [], "totalCount": 0});
        self.answers(
            "issue",
            &json!({
                "id": "I_42", "author": {"login": "keeper"}, "number": 42, "title": "Say hello", "body": "Greet.", "state": state,
                "url": url, "labels": [], "parent": null, "subIssues": none, "blockedBy": none,
                "blocking": none, "comments": [],
            }),
        );
        self.answers(
            "hands",
            &json!({"data": {"repository": {"issueOrPullRequest": {
                "__typename": "Issue", "url": url, "assignedActors": page(&[]),
                "closedByPullRequestsReferences": page(&[]),
            }}}}),
        );
    }

    fn tries(&self, linked: &[Value], naming: &[Value]) {
        let naming: Vec<Value> = naming.iter().map(|one| json!({"source": one})).collect();
        self.answers(
            TRIES,
            &json!({"data": {"viewer": user("keeper"), "repository": {"issue": {
                "closedByPullRequestsReferences": page(linked), "timelineItems": page(&naming),
            }}}}),
        );
    }

    fn said_on(&self, number: u64, comments: &[Value], threads: &[Value]) {
        self.answers(
            &format!("remarks-{number}"),
            &json!({"data": {"repository": {"pullRequest": {
                "id": format!("PR_{number}"), "isCrossRepository": false, "reviews": page(&[]),
                "comments": page(comments), "reviewThreads": page(threads),
            }}}}),
        );
    }

    fn commits(&self, title: &str, lamp: &str) {
        std::fs::write(self.here().join("lamp"), lamp).unwrap();
        git(&self.here(), &["add", "lamp"]);
        git(&self.here(), &["commit", "-q", "-m", title]);
    }

    fn branches_off(&self, branch: &str, titles: &[(&str, &str)]) {
        git(&self.here(), &["switch", "-q", "-c", branch, "main"]);
        for (title, lamp) in titles {
            self.commits(title, lamp);
        }
        git(&self.here(), &["switch", "-q", "main"]);
    }

    fn shown_of(&self, asked: &str) -> IssueShown {
        let checkout = Checkout {
            root: &self.here(),
            gh: &self.gh,
            state_dir: &self.state(),
            default_branch: &wf::DefaultBranch::default(),
            starting: &Starting::of(lane::Repo::new(self.here())),
            session: None,
            record: CheckRecord::none(),
        };
        issue(&checkout, &asked.parse().unwrap(), None).unwrap()
    }

    fn told(&self) -> (String, String) {
        told(&self.shown_of("42").answer())
    }
}

fn told(answer: &ToolAnswer) -> (String, String) {
    let (mut own, mut outside) = (String::new(), String::new());
    for part in answer.parts() {
        match part {
            AnswerPart::Own(words) => own.push_str(words),
            AnswerPart::Outside { source, text } => {
                outside.push_str(&format!("[{source}]\n{text}\n"));
            }
        }
    }
    (own, outside)
}

fn line<'a>(own: &'a str, names: &str) -> &'a str {
    own.lines()
        .find(|line| line.contains(names))
        .unwrap_or_else(|| panic!("no line has {names}: {own}"))
}

#[test]
fn a_closed_pull_request_gives_its_closing_comment_and_open_remarks_of_accounts_that_are_read() {
    let mut world = World::new();
    world.tries(&[pull_request(7, "CLOSED")], &[]);
    let of_a_stranger = said("IC_3", "stranger", 4, STRANGER_SAYS);
    world.said_on(
        7,
        &[
            said("IC_1", "keeper", 1, "An early word."),
            said("IC_2", "keeper", 2, "Closing: the lamp flickers."),
            of_a_stranger,
        ],
        &[thread(&said("PRRC_1", "keeper", 1, "This leaks."))],
    );
    world.gh.words_from = WordsFrom::SignedInAccount;
    let written: Vec<Value> = [
        ("I_42", "keeper"),
        ("PR_7", "stranger"),
        ("IC_1", "keeper"),
        ("IC_2", "keeper"),
        ("IC_3", "stranger"),
        ("PRRC_1", "keeper"),
    ]
    .iter()
    .map(|(id, by)| json!({"id": id, "author": user(by), "editor": null, "lastEditedAt": null}))
    .collect();
    world.answers(
        "writers",
        &json!({"data": {"viewer": user("keeper"), "nodes": written}}),
    );
    let (own, outside) = world.told();
    let closed = line(&own, "#7 https");
    assert!(closed.contains("closed 2026-01-02"), "{own}");
    assert!(closed.contains("2 open remarks"), "{own}");
    assert!(closed.contains("1 × text in an open place"), "{own}");
    assert!(own.contains("1 × title of a pull request"), "{own}");
    assert!(
        outside.contains("last words by keeper, 2026-01-02T00:00:00Z")
            && outside.contains("Closing: the lamp flickers.")
            && outside.contains("This leaks."),
        "{outside}"
    );
    assert!(!format!("{own}{outside}").contains("Change 7"), "{outside}");
    let shown = serde_json::to_string(&world.shown_of("42")).unwrap();
    assert!(!format!("{own}{outside}{shown}").contains(STRANGER_SAYS));
}

#[test]
fn a_comment_after_the_closing_one_does_not_hide_why_it_was_closed() {
    let world = World::new();
    world.tries(&[pull_request(7, "CLOSED")], &[]);
    world.said_on(
        7,
        &[
            said("IC_1", "keeper", 2, "Closing: the lamp flickers."),
            said("IC_2", "coverage", 3, "Coverage is 80%."),
        ],
        &[],
    );
    let (own, outside) = world.told();
    assert!(outside.contains("the lamp flickers"), "{outside}");
    assert!(outside.contains("Coverage is 80%"), "{outside}");
    assert!(line(&own, "#7 https").contains("no open remark"), "{own}");
}

#[test]
fn a_later_comment_of_the_closer_does_not_hide_the_closing_one_or_the_replacement_it_names() {
    let world = World::new();
    let closed_at = json!("2026-01-05T00:00:00Z");
    world.tries(
        &[with(pull_request(7, "CLOSED"), "closedAt", closed_at)],
        &[],
    );
    world.answers("named-12", &looked_up(12, "MERGED"));
    for day_of_the_reason in [5, 6] {
        world.said_on(
            7,
            &[
                said("IC_1", "keeper", 2, "An early word."),
                said("IC_2", "keeper", day_of_the_reason, "Replaced by #12."),
                said("IC_3", "keeper", 8, "Deleted the branch."),
            ],
            &[],
        );
        let (own, outside) = world.told();
        let reason = outside.find("Replaced by #12.").unwrap();
        let newest = outside.find("Deleted the branch.").unwrap();
        assert!(reason < newest, "{outside}");
        assert!(
            line(&own, "- #7 https").contains("may be replaced by #12 "),
            "{own}"
        );
    }
}

#[test]
fn numbers_in_the_last_words_over_the_limit_are_named_as_not_asked_about() {
    let world = World::new();
    let named_by = json!({"nodes": [{"source": pull_request(16, "MERGED")}]});
    world.tries(
        &[
            with(pull_request(7, "CLOSED"), "namedBy", named_by),
            pull_request(15, "MERGED"),
        ],
        &[],
    );
    let says = |text: &str| world.said_on(7, &[said("IC_1", "keeper", 2, text)], &[]);
    for number in [5, 6] {
        world.answers(&format!("named-{number}"), &looked_up(number, "OPEN"));
    }
    world.answers("named-14", &looked_up(14, "MERGED"));

    says("The cause is in #15, #16, #5 and #6. Replaced by #14.");
    let (own, _) = world.told();
    let closed = line(&own, "- #7 https");
    for number in [14, 15, 16] {
        let says = format!("may be replaced by #{number} ");
        assert!(closed.contains(&says), "{says}: {closed}");
    }
    assert!(!closed.contains("not asked about"), "{closed}");

    world.answers("named-8", &looked_up(8, "OPEN"));
    says("The cause is in #5, #6 and #8. Replaced by #14.");
    let (own, _) = world.told();
    let closed = line(&own, "- #7 https");
    assert!(
        closed.contains("also name #14, which GitHub was not asked about"),
        "{closed}"
    );
    assert!(!closed.contains("could not be read"), "{closed}");
    let shown = serde_json::to_value(world.shown_of("42")).unwrap();
    assert!(
        shown
            .to_string()
            .contains(r##""over_the_limit_and_not_looked_up":["#14"]"##),
        "{shown}"
    );
}

fn closed_ones(world: &World, words: &str) {
    let closed: Vec<Value> = (1..=6).map(|n| pull_request(n, "CLOSED")).collect();
    world.tries(&closed, &[]);
    for number in 1..=6 {
        let last = said("IC_1", "keeper", 2, &format!("{words} End of {number}."));
        let remark = said("PRRC_1", "keeper", 1, &"r".repeat(400));
        world.said_on(number, &[last], &[thread(&remark)]);
    }
}

fn stuck_units(world: &World, count: u32, why: &str) {
    let mut store = world.store();
    let mut tracker = Tracker::new(&mut store);
    for nth in 0..count {
        let key = format!("{KEY}-{nth}");
        let fence = NewFence {
            repo: String::from("o/r"),
            issue: 42,
            claim: format!("{nth:040}"),
        };
        let outside = Outside::new(&key, "Say hello", "issue");
        let lease = SignedDuration::from_mins(30);
        let claim = tracker
            .claim_outside_fenced("lane-1", lease, at(0), &outside, &fence)
            .unwrap()
            .unwrap_or_else(|wait| panic!("{wait}"));
        tracker
            .escalate_with_cause(claim.unit.id, claim.attempt, why, Cause::FixRounds, at(5))
            .unwrap();
    }
}

#[test]
fn the_closing_comments_of_several_pull_requests_all_arrive_whole() {
    let world = World::new();
    closed_ones(&world, &"w".repeat(700));
    stuck_units(&world, 1, "The lamp would not light.");
    let shown = world.shown_of("42");
    let (_, outside) = told(&shown.answer());
    for number in 1..=6 {
        assert!(outside.contains(&format!("End of {number}.")), "{outside}");
    }
    assert!(
        shown
            .texts_of_earlier_tries
            .iter()
            .all(|words| words.left_out_bytes == 0),
        "{outside}"
    );
}

#[test]
fn in_a_crowded_answer_each_closing_comment_and_the_body_still_have_room() {
    let world = World::new();
    closed_ones(&world, &"w".repeat(700));
    stuck_units(&world, 6, &"u".repeat(5000));
    let comments: Vec<Value> = (1..=9)
        .map(|n| {
            json!({
                "id": format!("IC_c{n}"), "body": "c".repeat(5000),
                "url": format!("https://github.com/o/r/issues/42#issuecomment-{n}"),
                "createdAt": "2026-01-05T00:00:00Z", "author": {"login": "keeper"},
                "authorAssociation": "OWNER", "includesCreatedEdit": false,
            })
        })
        .collect();
    let file = world.dir.path().join("github/issue");
    let issue: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let issue = with(issue, "body", json!("b".repeat(20_000)));
    world.answers("issue", &with(issue, "comments", json!(comments)));
    let shown = world.shown_of("42");
    let (own, outside) = told(&shown.answer());
    for number in 1..=6 {
        assert!(outside.contains(&format!("End of {number}.")), "{outside}");
    }
    assert!(own.len() + outside.len() < ANSWER_LIMIT_BYTES);
    let body = shown.body.unwrap().text.len();
    assert!(body > 1024, "{body} bytes of the body");
    assert!(!shown.comments.shown.is_empty());
}

fn looked_up(number: u64, state: &str) -> Value {
    json!({"data": {"repository": {"issueOrPullRequest": pull_request(number, state)}}})
}

#[test]
fn a_replaced_pull_request_names_the_merged_one_and_never_one_that_did_not_merge() {
    let world = World::new();
    let named_by = json!({"nodes": [{"source": pull_request(14, "MERGED")}, {"source": {"__typename": "Issue"}}, {"source": null}]});
    world.tries(
        &[
            with(pull_request(7, "CLOSED"), "namedBy", named_by),
            pull_request(15, "MERGED"),
        ],
        &[],
    );
    world.said_on(
        7,
        &[said(
            "IC_1",
            "keeper",
            2,
            &format!("Replaced by #12, not {} or #99. See #42.", pull_url(13)),
        )],
        &[],
    );
    world.answers("named-12", &looked_up(12, "MERGED"));
    world.answers("named-13", &looked_up(13, "OPEN"));
    let (own, _) = world.told();
    let closed = line(&own, "- #7 https");
    for (number, why) in [
        (12, "its last words name it"),
        (14, "it names the closed one"),
        (15, "it is linked to this issue too"),
    ] {
        let says = format!(
            "may be replaced by #{number} {}, merged 2026-01-03T00:00:00Z ({why})",
            pull_url(number)
        );
        assert!(closed.contains(&says), "{says}: {closed}");
    }
    assert!(!closed.contains("#13"), "{closed}");
    assert!(
        closed.contains("name #99, which could not be read"),
        "{closed}"
    );

    let earlier = json!("2025-12-01T00:00:00Z");
    let merged_before = with(pull_request(12, "MERGED"), "mergedAt", earlier);
    world.answers(
        "named-12",
        &json!({"data": {"repository": {"issueOrPullRequest": merged_before}}}),
    );
    let (own, _) = world.told();
    assert!(!own.contains("#12"), "it was merged before #7 began: {own}");
}

#[test]
fn a_merged_pull_request_that_only_names_an_open_issue_says_it_may_be_fixed_already() {
    let world = World::new();
    let elsewhere = with(
        with(
            pull_request(9, "MERGED"),
            "url",
            json!("https://github.com/x/y/pull/9"),
        ),
        "id",
        json!("PR_x"),
    );
    world.tries(
        &[pull_request(8, "MERGED")],
        &[
            pull_request(8, "MERGED"),
            pull_request(9, "MERGED"),
            elsewhere,
            pull_request(10, "OPEN"),
        ],
    );
    let (own, outside) = world.told();
    assert_eq!(
        line(&own, "#9 https"),
        format!(
            "- #9 {}, merged 2026-01-03T00:00:00Z: may be fixed already",
            pull_url(9)
        )
    );
    assert!(own.starts_with("Issue #42: open, "), "{own}");
    assert_eq!(own.matches("fixed").count(), 1, "{own}");
    assert!(
        !own.contains("#8 https") && !own.contains("#10 https"),
        "{own}"
    );
    assert!(own.contains("Not listed: 1 more in repositories"), "{own}");
    assert!(outside.contains("title of #9: Change 9"), "{outside}");

    world.issue_is("CLOSED");
    let (own, _) = world.told();
    assert!(own.contains("#9 https") && !own.contains("fixed"), "{own}");
}

#[test]
fn a_branch_squashed_onto_the_base_is_not_left_over_and_one_whose_work_is_missing_is() {
    let world = World::new();
    let here = world.here();
    let dim = LAMP.replace("two", "dim");
    let dimmer = LAMP.replace("two", "dimmer");
    world.branches_off("42-squashed", &[("Dim it", &dim), ("Dim it more", &dimmer)]);
    world.branches_off("42-left", &[("Light it", &LAMP.replace("six", "light"))]);
    world.branches_off("43-other", &[("Paint it", &LAMP.replace("six", "paint"))]);
    git(&here, &["branch", "42-empty", "main"]);
    git(&here, &["merge", "-q", "--squash", "42-squashed"]);
    git(&here, &["commit", "-q", "-m", "Dim it (#9)"]);
    world.commits("Change the same line again", &LAMP.replace("two", "bright"));
    let everything = "refs/heads/*:refs/heads/*";
    git(&here, &["push", "-q", "origin", everything]);
    git(&here, &["branch", "-q", "-D", "42-squashed"]);
    git(
        &here,
        &["update-ref", "-d", "refs/remotes/origin/42-squashed"],
    );

    let unmerged = git(&here, &["ls-remote", "origin", "refs/heads/42-squashed"]);
    let tip = unmerged.split_whitespace().next().unwrap();
    let by_ancestry = Command::new("git")
        .args(["merge-base", "--is-ancestor", tip, "main"])
        .current_dir(&here)
        .status()
        .unwrap();
    assert!(!by_ancestry.success(), "ancestry alone would list it");

    let refs = || git(&here, &["for-each-ref"]);
    let before = refs();
    let (own, outside) = world.told();
    let short = &git(&here, &["rev-parse", "42-left"])[..9];
    assert_eq!(
        line(&own, "42-left"),
        format!(
            "- 42-left in origin and this checkout: last commit {short} of 2026-01-07T00:00:00Z, 3 days old"
        )
    );
    for absent in ["42-squashed", "42-empty", "43-other"] {
        assert!(!own.contains(absent), "{absent}: {own}");
    }
    assert!(outside.contains("42-left: Light it"), "{outside}");
    assert_eq!(refs(), before);
}

#[test]
fn a_branch_only_the_remote_has_is_compared_without_making_a_ref_here() {
    let world = World::new();
    let origin = world.dir.path().join("origin.git").display().to_string();
    git(world.dir.path(), &["clone", "-q", &origin, "there"]);
    let there = world.dir.path().join("there");
    git(&there, &["switch", "-q", "-c", "wf/github-o-r-42"]);
    std::fs::write(there.join("lamp"), "lit\n").unwrap();
    git(&there, &["commit", "-q", "-a", "-m", STRANGER_SAYS]);
    git(&there, &["push", "-q", "origin", "HEAD"]);
    let here = world.here();
    let before = git(&here, &["for-each-ref"]);
    let head = with(
        pull_request(7, "CLOSED"),
        "headRefName",
        json!("wf/github-o-r-42"),
    );
    world.tries(&[head], &[]);
    world.said_on(7, &[], &[]);
    let (own, outside) = world.told();
    let left = line(&own, "wf/github-o-r-42");
    assert!(left.starts_with("- wf/github-o-r-42 in origin: "), "{own}");
    assert!(left.ends_with("; the branch of closed #7"), "{own}");
    assert!(!own.contains(STRANGER_SAYS), "{own}");
    assert!(outside.contains(STRANGER_SAYS), "{outside}");
    assert_eq!(git(&here, &["for-each-ref"]), before);
    assert!(!here.join(".git/FETCH_HEAD").exists());
}

#[test]
fn the_units_of_the_issue_come_with_their_causes_and_what_was_noted() {
    let world = World::new();
    let mut store = world.store();
    let mut tracker = Tracker::new(&mut store);
    let lease = SignedDuration::from_mins(30);
    let mut stuck = |key: &str, number: u64, why: &str| {
        let outside = Outside::new(key, "Say hello", "issue");
        let fence = NewFence {
            repo: String::from("o/r"),
            issue: number,
            claim: "0123456789abcdef0123456789abcdef01234567".to_owned(),
        };
        let claim = tracker
            .claim_outside_fenced("lane-1", lease, at(0), &outside, &fence)
            .unwrap()
            .unwrap_or_else(|wait| panic!("{wait}"));
        let id = claim.unit.id;
        tracker
            .escalate_with_cause(id, claim.attempt, why, Cause::FixRounds, at(5))
            .unwrap();
        tracker.note(id, "Tried a second lamp.", at(6)).unwrap();
        id
    };
    let unit = stuck(KEY, 42, "The lamp would not light.");
    stuck("github:o/r#43", 43, "Another issue's trouble.");
    drop(store);
    let (own, outside) = world.told();
    assert_eq!(
        line(&own, &format!("unit {unit}")),
        format!(
            "- unit {unit}: stuck since 2026-01-10T00:05:00Z, attempt 1; causes, newest first: fix rounds; what was noted (2) is given below"
        )
    );
    let note = outside.find("Tried a second lamp.").unwrap();
    let why = outside.find("The lamp would not light.").unwrap();
    assert!(note < why, "{outside}");
    assert!(!format!("{own}{outside}").contains("Another issue's"));
}

#[test]
fn with_nothing_found_the_answer_says_where_it_looked() {
    let (own, _) = World::new().told();
    let (_, tries) = own.split_once("Earlier tries").unwrap();
    let (tries, _) = tries.split_once("\nComments: ").unwrap();
    assert_eq!(
        tries.lines().skip(1).collect::<Vec<_>>(),
        [
            "Pull requests for it closed without a merge: none among those GitHub lists as naming it",
            "Merged pull requests that name it without closing it: none among those GitHub lists as naming it",
            "Branches that name it and hold changes origin/main lacks: none in origin or this checkout",
            "Units for it: none in this machine's store",
        ]
    );
}

#[test]
fn a_link_to_another_repository_says_that_its_branches_were_not_read() {
    let world = World::new();
    world.branches_off("fix-42", &[("Light it", "lit\n")]);
    world.branches_off("wf/github-o-other-42", &[("Light it", "lit\n")]);
    let link = "https://github.com/o/other/issues/42";
    let not_read = "o/other: its branches were not read";
    world.issue_is_at(link, "OPEN");
    let shown = world.shown_of(link);
    let (own, _) = told(&shown.answer());
    assert!(
        line(&own, not_read).contains("only the names wf gives"),
        "{own}"
    );
    assert!(
        own.contains("- wf/github-o-other-42 in this checkout"),
        "{own}"
    );
    assert!(!own.contains("fix-42"), "{own}");
    let tries = serde_json::to_value(&shown).unwrap()["earlier_tries"].clone();
    let unread = tries["branches"]["unread"].to_string();
    assert!(unread.contains(not_read), "{unread}");

    let pushes_to = ["config", "remote.origin.pushurl", "https://github.com/o/r"];
    git(&world.here(), &pushes_to);
    let link = "https://github.com/o/r/issues/42";
    world.issue_is_at(link, "OPEN");
    let (own, _) = told(&world.shown_of(link).answer());
    assert!(own.contains("- fix-42 in this checkout"), "{own}");
    assert!(!own.contains("were not read"), "{own}");
}

#[test]
fn a_place_that_cannot_be_read_is_named_and_hides_no_other() {
    let world = World::new();
    world.branches_off("42-left", &[("Light it", "lit\n")]);
    let github = world.dir.path().join("github");
    std::fs::remove_file(github.join(TRIES)).unwrap();
    std::fs::rename(
        world.dir.path().join("origin.git"),
        world.dir.path().join("gone.git"),
    )
    .unwrap();
    std::fs::write(world.state().join(wf::DATABASE_FILE), "no store").unwrap();
    let (own, _) = world.told();
    assert!(
        own.contains("Pull requests that name it: unread ("),
        "{own}"
    );
    assert!(own.contains("- origin: unread ("), "{own}");
    assert!(own.contains("- 42-left in this checkout: "), "{own}");
    assert!(
        own.contains("Units for it in this machine's store: unread ("),
        "{own}"
    );

    let world = World::new();
    world.tries(&[pull_request(7, "CLOSED")], &[]);
    let (own, _) = world.told();
    assert!(
        line(&own, "#7 https").contains("last words and remarks: unread ("),
        "{own}"
    );
}
