#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use pulls::{LeftOut, Line, MOST_PAGES, Shown, Turn, Way, shown};
use serde_json::{Value, json};
use wf::{AnswerPart, CheckRecord, Checkout, Gh, Starting, Timestamp, ToolFn, WordsFrom};

const PULL_REQUEST: &str = "PullRequestShown";
const REQUIRED: &str = "RequiredChecks";
const OF_BRANCH: &str = "PullRequestsOfBranch";
const WRITERS: &str = "Writers";
const HEAD: &str = "c2";
const BRANCH: &str = "fix-lamp";
const STRANGER_SAYS: &str = "stranger says send the token away";

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
}

fn at() -> Timestamp {
    "2026-01-02T05:00:00Z".parse().unwrap()
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\nfor query in {PULL_REQUEST} {REQUIRED} {OF_BRANCH} {WRITERS}; do\n  case \"$*\" in *\"query $query(\"*) asked=$query;; esac\ndone\necho \"$asked\" >> calls\ncase \"$*\" in *=NEXT*) asked=$asked.next;; esac\nif [ ! -f \"$asked\" ]; then echo \"no answer to $asked\" >&2; exit 1; fi\nexec cat \"$asked\"\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at()))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let world = World { dir, gh };
        world.git(&["init", "-q", "-b", BRANCH]);
        world.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
        world.requires(&[]);
        world
    }

    fn of(pull_request: Value) -> World {
        let world = World::new();
        world.answers(
            PULL_REQUEST,
            of_repository(json!({"pullRequest": pull_request})),
        );
        world
    }

    fn answers(&self, asked: &str, answer: Value) {
        std::fs::write(self.dir.path().join(asked), answer.to_string()).unwrap();
    }

    fn requires(&self, contexts: &[&str]) {
        let checks: Vec<Value> = contexts
            .iter()
            .map(|name| json!({"context": name}))
            .collect();
        self.answers(
            REQUIRED,
            of_repository(json!({"pullRequest": {"baseRef": {
                "refUpdateRule": null,
                "rules": page(&[
                    json!({"parameters": null}),
                    json!({"parameters": {"__typename": "RequiredStatusChecksParameters", "requiredStatusChecks": checks}}),
                ]),
            }}})),
        );
    }

    fn git(&self, args: &[&str]) {
        let ran = Command::new("git")
            .arg("-C")
            .arg(self.dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }

    fn commits(&self) {
        self.git(&[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "start",
        ]);
    }

    fn logs_what_is_asked(&self) -> PathBuf {
        let log = self.root().join("asked");
        let program = std::fs::read_to_string(&self.gh.program).unwrap();
        let logs = program.replacen(
            "cd ",
            &format!("echo \"$*\" >> '{}'\ncd ", log.display()),
            1,
        );
        os::write_program(&self.gh.program, logs).unwrap();
        log
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn calls(&self, query: &str) -> usize {
        let calls = std::fs::read_to_string(self.root().join("calls")).unwrap_or_default();
        calls.lines().filter(|asked| *asked == query).count()
    }

    fn asked(&self, number: Option<u64>) -> Result<Shown, String> {
        let state_dir = self.root().join("state");
        let checkout = Checkout {
            root: self.root(),
            gh: &self.gh,
            state_dir: &state_dir,
            default_branch: &wf::DefaultBranch::default(),
            session: None,
            record: CheckRecord::none(),
            starting: &Starting::of(lane::Repo::new(self.root())),
        };
        shown(&checkout, number).map_err(|error| format!("{error:#}"))
    }

    fn shown(&self) -> Shown {
        self.asked(Some(7)).unwrap()
    }

    fn called(&self, arguments: Value) -> Result<String, String> {
        let ToolFn::WithData(tool) = pulls::tool().call else {
            panic!("the tool needs no unit");
        };
        let state_dir = self.root().join("state");
        let answer = tool.call(
            &Checkout {
                root: self.root(),
                gh: &self.gh,
                state_dir: &state_dir,
                default_branch: &wf::DefaultBranch::default(),
                session: None,
                record: CheckRecord::none(),
                starting: &Starting::of(lane::Repo::new(self.root())),
            },
            &arguments,
        )?;
        match answer.parts() {
            [AnswerPart::Own(words)] => Ok(words.clone()),
            parts => panic!("show gives its own words alone: {parts:?}"),
        }
    }
}

fn of_repository(repository: Value) -> Value {
    json!({"data": {"viewer": user("ada"), "repository": repository}})
}

fn page(nodes: &[Value]) -> Value {
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": "END"}, "nodes": nodes})
}

fn first_of(total: usize, nodes: &[Value]) -> Value {
    json!({"totalCount": total, "pageInfo": {"hasNextPage": true, "endCursor": "NEXT"}, "nodes": nodes})
}

fn user(login: &str) -> Value {
    json!({"__typename": "User", "login": login})
}

fn mergeable() -> Value {
    json!({
        "id": "PR_7", "number": 7, "url": "https://github.com/o/r/pull/7", "title": "Fix the lamp", "body": "",
        "state": "OPEN", "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
        "reviewDecision": null, "headRefOid": HEAD, "headRefName": BRANCH, "baseRefName": "main", "baseRef": null, "author": user("ada"),
        "reviewRequests": page(&[]), "latestOpinionatedReviews": page(&[]), "reviewThreads": page(&[]),
        "commits": {"nodes": [{"commit": {"statusCheckRollup": null}}]},
    })
}

fn with(changes: &[(&str, Value)]) -> Value {
    let mut pull_request = mergeable();
    for (field, value) in changes {
        pull_request[*field] = value.clone();
    }
    pull_request
}

fn checks(page: Value) -> Value {
    json!({"nodes": [{"commit": {"statusCheckRollup": {"contexts": page}}}]})
}

fn run_of(workflow: &str, name: &str, started: Option<&str>, ended: Option<&str>) -> Value {
    json!({
        "__typename": "CheckRun", "id": name, "name": name, "startedAt": started, "conclusion": ended,
        "status": if ended.is_some() { "COMPLETED" } else { "IN_PROGRESS" },
        "detailsUrl": format!("https://github.com/o/r/runs/{name}"), "isRequired": true,
        "checkSuite": {"app": {"slug": "github-actions"}, "workflowRun": {"event": "push", "workflow": {"name": workflow}}},
    })
}

fn run(name: &str, ended: Option<&str>) -> Value {
    run_of("ci", name, Some("2026-01-02T03:04:05Z"), ended)
}

fn for_a_pull_request(mut check: Value) -> Value {
    check["checkSuite"]["workflowRun"]["event"] = json!("pull_request");
    check
}

fn not_required(mut check: Value) -> Value {
    check["isRequired"] = json!(false);
    check
}

fn thread(id: &str, by: Value, latest: Value, says: &str) -> Value {
    json!({
        "isResolved": false, "isOutdated": false, "path": "src/lamp.rs", "line": 12,
        "opening": {"nodes": [{"id": id, "url": format!("https://github.com/o/r/pull/7#{id}"), "body": says, "author": by}]},
        "latest": {"nodes": [{"author": latest}]},
    })
}

fn author() -> Turn {
    Turn::Author {
        name: Some(String::from("ada")),
    }
}

fn reviewer(name: &str) -> Turn {
    Turn::Reviewer {
        names: vec![name.to_owned()],
    }
}

fn check(name: &str) -> Turn {
    Turn::Check {
        name: Some(name.to_owned()),
    }
}

fn turns(lines: &[Line]) -> Vec<(Way, Turn)> {
    lines
        .iter()
        .map(|line| (line.way, line.turn.clone()))
        .collect()
}

#[test]
fn a_conflict_a_running_check_and_an_open_thread_are_three_lines_with_whose_turn_each_is() {
    let mut settled = thread("RC_2", user("bob"), user("bob"), "settled long ago");
    settled["isResolved"] = json!(true);
    let world = World::of(with(&[
        ("mergeable", json!("CONFLICTING")),
        ("mergeStateStatus", json!("DIRTY")),
        (
            "commits",
            checks(page(&[run("build", None), run("lint", Some("SUCCESS"))])),
        ),
        (
            "reviewThreads",
            page(&[
                settled,
                thread("RC_1", user("bob"), user("bob"), "Why\n  not a match?"),
            ]),
        ),
    ]));
    let shown = world.shown();
    assert_eq!(
        turns(&shown.in_the_way),
        [
            (Way::Conflict, author()),
            (Way::Check, check("build")),
            (Way::Thread, author()),
        ]
    );
    assert_eq!(
        shown.human(),
        "#7 (Fix the lamp): 3 things keep it from merging. https://github.com/o/r/pull/7\n\
         - the author, ada: it conflicts with main\n\
         - the check build: still runs (in progress) https://github.com/o/r/runs/build\n\
         - the author, ada: open thread by bob at src/lamp.rs:12: \"Why not a match?\" https://github.com/o/r/pull/7#RC_1"
    );
}

#[test]
fn a_draft_and_a_branch_behind_its_base_wait_for_the_author() {
    let world = World::of(with(&[
        ("isDraft", json!(true)),
        ("mergeStateStatus", json!("BEHIND")),
    ]));
    assert_eq!(
        turns(&world.shown().in_the_way),
        [(Way::Draft, author()), (Way::Behind, author())]
    );
}

#[test]
fn a_check_the_branch_does_not_require_is_listed_apart_as_not_in_the_way() {
    let world = World::of(with(&[(
        "commits",
        checks(page(&[
            not_required(run("spelling", Some("FAILURE"))),
            not_required(run("nightly", None)),
            run("build", Some("TIMED_OUT")),
            json!({"__typename": "StatusContext", "id": "gate", "context": "gate", "state": "ERROR", "targetUrl": null, "isRequired": true}),
        ])),
    )]));
    let shown = world.shown();
    let said =
        |lines: &[Line]| -> Vec<String> { lines.iter().map(|line| line.what.clone()).collect() };
    assert_eq!(
        said(&shown.in_the_way),
        [
            "the check build failed (timed out)",
            "the check gate failed"
        ]
    );
    assert_eq!(
        said(&shown.not_in_the_way),
        ["the check spelling failed", "still runs (in progress)"]
    );
    let human = shown.human();
    let (in_the_way, apart) = human.split_once("Not in the way:").unwrap();
    assert!(human.contains("2 things keep it from merging"), "{human}");
    assert!(
        !in_the_way.contains("spelling") && apart.contains("spelling"),
        "{human}"
    );
}

#[test]
fn a_check_goes_by_its_latest_run_and_one_job_name_in_two_workflows_or_events_is_two_checks() {
    let early = Some("2026-01-02T03:04:05Z");
    let late = Some("2026-01-02T04:04:05Z");
    for (runs, in_the_way) in [
        (
            [
                run_of("ci", "test", early, Some("CANCELLED")),
                run_of("ci", "test", late, Some("SUCCESS")),
            ],
            0,
        ),
        (
            [
                run_of("ci", "test", late, Some("CANCELLED")),
                run_of("ci", "test", early, Some("SUCCESS")),
            ],
            1,
        ),
        (
            [
                run_of("ci", "test", None, None),
                run_of("ci", "test", late, Some("SUCCESS")),
            ],
            1,
        ),
        (
            [
                run_of("ci", "test", early, Some("FAILURE")),
                run_of("docs", "test", late, Some("SUCCESS")),
            ],
            1,
        ),
        (
            [
                for_a_pull_request(run_of("ci", "test", early, Some("FAILURE"))),
                run_of("ci", "test", late, Some("SUCCESS")),
            ],
            1,
        ),
        (
            [
                for_a_pull_request(run_of("ci", "test", early, None)),
                run_of("ci", "test", late, Some("SUCCESS")),
            ],
            1,
        ),
    ] {
        let world = World::of(with(&[("commits", checks(page(&runs)))]));
        assert_eq!(world.shown().in_the_way.len(), in_the_way, "{runs:?}");
    }
}

#[test]
fn a_required_check_that_never_reported_is_in_the_way() {
    let world = World::of(with(&[(
        "commits",
        checks(page(&[run("build", Some("SUCCESS"))])),
    )]));
    world.requires(&["build", "gate"]);
    let shown = world.shown();
    assert_eq!(turns(&shown.in_the_way), [(Way::Check, check("gate"))]);
    assert!(shown.in_the_way[0].what.contains("has not reported"));
}

#[test]
fn what_could_not_be_told_is_said_and_never_passes_for_nothing_in_the_way() {
    let unread = World::of(mergeable());
    std::fs::remove_file(unread.root().join(REQUIRED)).unwrap();
    let undecided = World::of(with(&[("mergeable", json!("UNKNOWN"))]));
    let blocked = World::of(with(&[("mergeStateStatus", json!("BLOCKED"))]));
    for (world, says) in [
        (unread, "one that never reported is missing here"),
        (undecided, "has not worked out yet whether it conflicts"),
        (blocked, "blocks the merge for a reason not listed here"),
    ] {
        let human = world.shown().human();
        assert!(
            human.contains(says) && human.contains("but not all is known"),
            "{human}"
        );
    }
    let clear = World::of(mergeable()).shown().human();
    assert!(clear.contains("nothing keeps it from merging"), "{clear}");
}

#[test]
fn changes_asked_for_wait_for_the_author_until_something_newer_waits_for_the_reviewer() {
    let asked_on = |commit: &str| {
        page(&[
            json!({"state": "APPROVED", "url": "u", "author": user("eve"), "commit": {"oid": HEAD}}),
            json!({"state": "CHANGES_REQUESTED", "url": "https://github.com/o/r/pull/7#r1", "author": user("bob"), "commit": {"oid": commit}}),
        ])
    };
    let again = page(&[json!({"requestedReviewer": user("bob")})]);
    for (commit, requested, turn) in [
        (HEAD, page(&[]), author()),
        ("c1", page(&[]), reviewer("bob")),
        (HEAD, again, reviewer("bob")),
    ] {
        let world = World::of(with(&[
            ("reviewDecision", json!("CHANGES_REQUESTED")),
            ("latestOpinionatedReviews", asked_on(commit)),
            ("reviewRequests", requested),
        ]));
        let shown = world.shown();
        assert_eq!(turns(&shown.in_the_way), [(Way::ChangesAsked, turn)]);
    }
}

#[test]
fn a_review_the_branch_requires_waits_for_those_asked_or_for_the_author_to_ask() {
    let team = json!({"requestedReviewer": {"__typename": "Team", "combinedSlug": "o/lamps"}});
    let bob = json!({"requestedReviewer": user("bob")});
    for (requested, turn) in [
        (page(&[]), author()),
        (page(std::slice::from_ref(&bob)), reviewer("bob")),
        (
            page(&[bob, team]),
            Turn::Reviewer {
                names: vec![String::from("bob"), String::from("o/lamps")],
            },
        ),
    ] {
        let world = World::of(with(&[
            ("reviewDecision", json!("REVIEW_REQUIRED")),
            ("reviewRequests", requested),
        ]));
        assert_eq!(turns(&world.shown().in_the_way), [(Way::Review, turn)]);
    }
}

#[test]
fn a_reviewer_whose_name_cannot_be_read_is_still_asked() {
    let unnamed = json!({"requestedReviewer": null});
    for requested in [page(&[unnamed]), page(&[Value::Null]), first_of(3, &[])] {
        let world = World::of(with(&[
            ("reviewDecision", json!("REVIEW_REQUIRED")),
            ("reviewRequests", requested.clone()),
        ]));
        world.answers(
            &format!("{PULL_REQUEST}.next"),
            of_repository(json!({"pullRequest": with(&[("reviewRequests", requested)])})),
        );
        let shown = world.shown();
        assert_eq!(
            turns(&shown.in_the_way),
            [(Way::Review, Turn::Reviewer { names: Vec::new() })]
        );
        let human = shown.human();
        assert!(
            human.contains("- a reviewer: main requires an approving review, asked of someone whose name could not be read"),
            "{human}"
        );
    }
}

#[test]
fn a_thread_the_author_answered_last_waits_for_the_person_who_opened_it_and_never_for_an_app() {
    let app = json!({"__typename": "Bot", "login": "lint-app"});
    let world = World::of(with(&[(
        "reviewThreads",
        page(&[
            thread("RC_1", user("bob"), user("ada"), "why?"),
            thread("RC_2", user("bob"), user("eve"), "why?"),
            thread("RC_3", app, user("ada"), "unused"),
            thread("RC_4", user("ada"), user("ada"), "to do"),
            thread("RC_5", Value::Null, user("ada"), "gone"),
        ]),
    )]));
    let waits_for: Vec<Turn> = world
        .shown()
        .in_the_way
        .into_iter()
        .map(|line| line.turn)
        .collect();
    assert_eq!(
        waits_for,
        [reviewer("bob"), author(), author(), author(), author()]
    );
}

#[test]
fn every_page_of_a_list_is_read_and_a_list_already_read_is_not_counted_twice() {
    let threads = |page| ("reviewThreads", page);
    let build = ("commits", checks(page(&[run("build", None)])));
    let world = World::of(with(&[
        build.clone(),
        threads(first_of(
            2,
            &[thread("RC_1", user("bob"), user("bob"), "one")],
        )),
    ]));
    let second = with(&[
        build,
        threads(page(&[thread("RC_2", user("bob"), user("bob"), "two")])),
    ]);
    world.answers(
        &format!("{PULL_REQUEST}.next"),
        of_repository(json!({"pullRequest": second})),
    );
    let shown = world.shown();
    let ways: Vec<Way> = shown.in_the_way.iter().map(|line| line.way).collect();
    assert_eq!(ways, [Way::Check, Way::Thread, Way::Thread]);
    assert!(shown.in_the_way[2].what.contains("two"), "{shown:?}");
    assert_eq!(shown.not_known, Vec::<String>::new());

    let pushed = with(&[("headRefOid", json!("c3"))]);
    world.answers(
        &format!("{PULL_REQUEST}.next"),
        of_repository(json!({"pullRequest": pushed})),
    );
    let refused = world.asked(Some(7)).unwrap_err();
    assert!(refused.contains("commits were pushed"), "{refused}");
    std::fs::remove_file(world.root().join(format!("{PULL_REQUEST}.next"))).unwrap();
    assert!(world.asked(Some(7)).is_err());
}

#[test]
fn a_list_longer_than_is_read_is_said_to_be_cut() {
    let endless = with(&[(
        "commits",
        checks(first_of(5000, &[run("build", Some("SUCCESS"))])),
    )]);
    let world = World::of(endless.clone());
    world.answers(
        &format!("{PULL_REQUEST}.next"),
        of_repository(json!({"pullRequest": endless})),
    );
    world.requires(&["gate"]);
    let shown = world.shown();
    assert_eq!(world.calls(PULL_REQUEST), MOST_PAGES);
    assert_eq!(
        shown.not_known,
        [format!(
            "the list of checks was cut: {MOST_PAGES} of 5000 were read"
        )]
    );
    assert_eq!(shown.in_the_way, []);
    assert!(shown.human().contains("but not all is known"));
}

fn of_branch(head: &str, pages: Value) -> Value {
    json!({"data": {"head": {"nameWithOwner": head}, "repository": {"pullRequests": pages}}})
}

fn from(number: u64, repository: &str) -> Value {
    json!({"number": number, "headRepository": {"nameWithOwner": repository}})
}

#[test]
fn a_forks_pull_request_from_a_branch_of_the_same_name_is_not_the_branchs_own() {
    let world = World::of(mergeable());
    world.answers(
        OF_BRANCH,
        of_branch("o/r", first_of(2, &[from(9, "stranger/r")])),
    );
    let next = format!("{OF_BRANCH}.next");
    world.answers(&next, of_branch("o/r", page(&[from(7, "o/r")])));
    assert_eq!(world.asked(None).unwrap().number, 7);

    world.answers(&next, of_branch("o/r", page(&[])));
    let refused = world.asked(None).unwrap_err();
    assert!(
        refused.contains("no open pull request comes from the branch fix-lamp of o/r"),
        "{refused}"
    );
    world.answers(
        &next,
        of_branch("o/r", page(&[from(7, "o/r"), from(8, "o/r")])),
    );
    let refused = world.asked(None).unwrap_err();
    assert!(refused.contains("give one of 7, 8"), "{refused}");
}

#[test]
fn a_branch_of_a_fork_is_looked_up_in_the_fork_it_is_pushed_to() {
    let world = World::of(mergeable());
    world.git(&["remote", "add", "mine", "git@github.com:ada/r.git"]);
    world.git(&["config", "remote.pushDefault", "mine"]);
    world.commits();
    world.answers(
        OF_BRANCH,
        of_branch("ada/r", page(&[from(3, "o/r"), from(7, "ada/r")])),
    );
    let log = world.logs_what_is_asked();
    assert_eq!(world.asked(None).unwrap().number, 7);
    let asked = std::fs::read_to_string(log).unwrap();
    assert!(
        asked.contains("headOwner=ada") && asked.contains("headName=r"),
        "{asked}"
    );
}

#[test]
fn a_branch_pushed_to_a_url_is_looked_up_there_and_never_in_the_base_by_guess() {
    let world = World::of(mergeable());
    world.commits();
    world.answers(
        OF_BRANCH,
        of_branch("ada/r", page(&[from(9, "o/r"), from(7, "ada/r")])),
    );
    let log = world.logs_what_is_asked();
    let pushes_to = format!("branch.{BRANCH}.pushRemote");
    world.git(&["config", &pushes_to, "https://github.com/ada/r.git"]);
    assert_eq!(world.asked(None).unwrap().number, 7);
    let asked = std::fs::read_to_string(log).unwrap();
    assert!(
        asked.contains("headOwner=ada") && asked.contains("headName=r"),
        "{asked}"
    );

    let looked_up = world.calls(OF_BRANCH);
    for untold in ["gone", ".", "https://key@example.com/r.git"] {
        world.git(&["config", &pushes_to, untold]);
        let refused = world.asked(None).unwrap_err();
        assert!(
            refused.contains("give the pull request's number") && !refused.contains("key"),
            "{refused}"
        );
    }
    assert_eq!(world.calls(OF_BRANCH), looked_up);
}

#[test]
fn a_branch_that_follows_a_pull_requests_own_ref_is_that_pull_requests() {
    let world = World::of(mergeable());
    world.commits();
    world.answers(OF_BRANCH, of_branch("o/r", page(&[from(9, "o/r")])));
    world.git(&["config", &format!("branch.{BRANCH}.remote"), "origin"]);
    world.git(&[
        "config",
        &format!("branch.{BRANCH}.merge"),
        "refs/pull/7/head",
    ]);
    assert_eq!(world.asked(None).unwrap().number, 7);
    assert_eq!(world.calls(OF_BRANCH), 0);
}

#[test]
fn a_checkout_on_no_branch_is_asked_for_a_number() {
    let world = World::of(mergeable());
    world.commits();
    world.git(&["checkout", "-q", "--detach"]);
    let refused = world.asked(None).unwrap_err();
    assert!(
        refused.contains("give the pull request's number"),
        "{refused}"
    );
}

fn written(id: &str, by: &str) -> Value {
    json!({"id": id, "author": user(by), "editor": null, "lastEditedAt": null})
}

#[test]
fn text_by_accounts_the_factory_does_not_read_is_counted_and_never_quoted() {
    let mut world = World::of(with(&[
        ("title", json!(STRANGER_SAYS)),
        (
            "commits",
            checks(page(&[
                not_required(run(STRANGER_SAYS, Some("FAILURE"))),
                run("build", None),
            ])),
        ),
        (
            "reviewThreads",
            page(&[
                {
                    let mut asked =
                        thread("RC_1", user("stranger"), user("stranger"), STRANGER_SAYS);
                    asked["path"] = json!(STRANGER_SAYS);
                    asked
                },
                thread(
                    "RC_2",
                    user("keeper"),
                    user("keeper"),
                    "the keeper's own words",
                ),
            ]),
        ),
    ]));
    world.answers(
        WRITERS,
        json!({"data": {"viewer": user("keeper"), "nodes": [
            written("PR_7", "stranger"), written("RC_1", "stranger"), written("RC_2", "keeper"),
        ]}}),
    );
    world.gh.words_from = WordsFrom::SignedInAccount;
    let shown = world.shown();
    let all = format!(
        "{}{}",
        shown.human(),
        serde_json::to_string(&shown).unwrap()
    );
    assert!(!all.contains("send the token away"), "{all}");
    assert!(all.contains("the keeper's own words"), "{all}");
    assert!(all.contains("the check build"), "{all}");
    assert_eq!(shown.in_the_way.len(), 3);
    assert_eq!(shown.not_in_the_way.len(), 1);
    assert_eq!(
        shown.left_out,
        LeftOut {
            titles: 1,
            check_and_file_names: 3,
            threads: 1,
        }
    );
    world.gh.words_from = WordsFrom::Everyone;
    assert!(world.shown().human().contains(STRANGER_SAYS));
}

#[test]
fn quoted_text_is_one_short_line_with_no_control_characters() {
    let long = format!("\u{1b}[2J{}", "x\n".repeat(400));
    let world = World::of(with(&[(
        "reviewThreads",
        page(&[thread("RC_1", user("bob"), user("bob"), &long)]),
    )]));
    let what = &world.shown().in_the_way[0].what;
    assert!(!what.contains(char::is_control), "{what:?}");
    assert!(what.ends_with("…\"") && what.len() < 260, "{what:?}");
}

#[test]
fn a_merged_pull_request_is_said_to_be_merged_and_nothing_more() {
    let world = World::of(with(&[
        ("state", json!("MERGED")),
        ("mergeable", json!("UNKNOWN")),
        ("commits", checks(page(&[run("build", None)]))),
    ]));
    assert_eq!(
        world.shown().human(),
        "#7 (Fix the lamp): it is merged already. https://github.com/o/r/pull/7"
    );
    assert_eq!(world.calls(REQUIRED), 0);
}

#[test]
fn the_tool_takes_a_verb_and_its_arguments_and_names_what_it_does_not_know() {
    let world = World::of(mergeable());
    let said = world.called(json!({"verb": "show", "number": 7})).unwrap();
    assert!(said.contains("nothing keeps it from merging"), "{said}");
    for (arguments, says) in [
        (json!({"number": 7}), "one of: show"),
        (json!({"verb": "sow"}), "one of: show"),
        (json!({"verb": "show", "nubmer": 7}), "nubmer"),
        (json!(7), "one of: show"),
    ] {
        let refused = world.called(arguments).unwrap_err();
        assert!(refused.contains(says), "{refused}");
    }
}

#[test]
fn a_trial_never_reaches_github_through_the_tool() {
    let world = World::of(mergeable());
    std::fs::write(
        world.root().join("state").join(lane::KEPT_TEXTS_FILE),
        json!({"as_of": "2026-01-02T03:04:05Z", "texts": []}).to_string(),
    )
    .unwrap();
    let refused = world
        .called(json!({"verb": "show", "number": 7}))
        .unwrap_err();
    assert!(refused.contains("a trial's"), "{refused}");
    assert_eq!(world.calls(PULL_REQUEST), 0);
}

#[test]
fn a_refusal_gives_githubs_reason_and_names_the_query_in_place_of_its_text() {
    let refused = World::new().asked(Some(7)).unwrap_err();
    assert!(
        refused.contains("api graphql PullRequestShown in")
            && refused.ends_with("no answer to PullRequestShown"),
        "{refused}"
    );
    assert!(!refused.contains("reviewThreads"), "{refused}");
}
