#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use wf::{AnswerPart, CheckRecord, Checkout, Gh, Starting, Timestamp, ToolFn};

const ANSWERED: [&str; 8] = [
    "PullRequestShown",
    "RequiredChecks",
    "PullRequestBehind",
    "IssuesNamedByPullRequest",
    "PullRequestsOfBranch",
    "PullRequestStanding",
    "Remarks",
    "Writers",
];
const NOW: &str = "2026-01-30T12:00:00Z";
const LONG_AGO: &str = "2026-01-01T12:00:00Z";
const SINCE: &str = "2026-01-20T12:00:00Z";
const TODAY: &str = "2026-01-30T09:00:00Z";
const BRANCH: &str = "fix-lamp";
const UNITS_BRANCH: &str = "wf/unit-lamp";
const URL: &str = "https://github.com/o/r/pull/7";

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
    shown: Value,
    behind: Value,
    branch: &'static str,
}

fn git_at(dir: &Path, at: &str, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(["-c", "user.name=ada", "-c", "user.email=ada@example.com"])
        .args(args)
        .env("GIT_COMMITTER_DATE", at)
        .env("GIT_AUTHOR_DATE", at)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_at(dir, LONG_AGO, args)
}

fn commit(dir: &Path, at: &str, file: &str, text: &str, subject: &str) -> String {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-A"]);
    git_at(dir, at, &["commit", "-q", "-m", subject]);
    git(dir, &["rev-parse", "HEAD"])
}

fn user(login: &str) -> Value {
    json!({"__typename": "User", "login": login})
}

fn page(nodes: &[Value]) -> Value {
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn merged(number: u64, title: &str) -> Value {
    json!({
        "id": format!("PR_{number}"), "number": number, "url": format!("https://github.com/o/r/pull/{number}"),
        "title": title, "state": "MERGED", "mergedAt": SINCE,
    })
}

fn issue(state: &str, closing: &[Value], naming: &[Value]) -> Value {
    let naming: Vec<Value> = naming.iter().map(|one| json!({"source": one})).collect();
    json!({
        "__typename": "Issue", "id": "I_5", "number": 5, "url": "https://github.com/o/r/issues/5", "title": "The lamp is dark",
        "state": state, "stateReason": (state == "CLOSED").then_some("NOT_PLANNED"),
        "closedAt": (state == "CLOSED").then_some(SINCE), "repository": {"nameWithOwner": "o/r"},
        "closedByPullRequestsReferences": {"totalCount": closing.len(), "nodes": closing},
        "timelineItems": {"pageInfo": {"hasPreviousPage": false}, "nodes": naming},
    })
}

fn closes(issue: &Value) -> Value {
    json!({"totalCount": 1, "nodes": [issue]})
}

impl World {
    fn new() -> World {
        World::on(BRANCH)
    }

    fn on(branch: &'static str) -> World {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        std::fs::create_dir(top.join("state")).unwrap();
        git(top, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git(top, &["init", "-q", "-b", "main", "writer"]);
        let writer = top.join("writer");
        git(&writer, &["remote", "add", "origin", "../origin.git"]);
        commit(&writer, LONG_AGO, "lamp.txt", "dark\n", "Start");
        commit(&writer, LONG_AGO, "other.txt", "one\n", "Another file");
        git(&writer, &["push", "-q", "origin", "main"]);
        git(&writer, &["switch", "-q", "-c", branch]);
        let head = commit(&writer, LONG_AGO, "lamp.txt", "lit\n", "Light the lamp");
        git(&writer, &["push", "-q", "origin", branch]);
        git(top, &["clone", "-q", "origin.git", "here"]);
        let github = "https://github.com/o/r.git";
        git(
            &top.join("here"),
            &["remote", "set-url", "--push", "origin", github],
        );
        let program = top.join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\nasked=unknown\nfor query in {}; do\n  case \"$*\" in *\"query $query(\"*) asked=$query;; esac\ndone\ncase \"$*\" in *activity*) asked=activity;; esac\necho \"$asked $*\" >> calls\nif [ ! -f \"$asked\" ]; then echo \"no answer to $asked\" >&2; exit 1; fi\nexec cat \"$asked\"\n",
                top.display(),
                ANSWERED.join(" ")
            ),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(NOW.parse().unwrap()))
        };
        gh.backoff.file = Some(top.join("github.json"));
        let world = World {
            shown: json!({
                "id": "PR_7", "number": 7, "url": URL, "title": "Fix the lamp", "body": "", "state": "OPEN", "isDraft": true,
                "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "reviewDecision": null, "headRefOid": head,
                "headRefName": branch, "baseRefName": "main", "baseRef": null, "author": user("ada"), "reviewRequests": page(&[]),
                "latestOpinionatedReviews": page(&[]), "reviewThreads": page(&[]), "commits": {"nodes": []},
            }),
            behind: json!({
                "body": "It lights the lamp.", "mergedAt": null, "isCrossRepository": false,
                "headRepository": {"nameWithOwner": "o/r"},
                "commits": {"nodes": [{"commit": {"committedDate": LONG_AGO}}]},
                "closingIssuesReferences": closes(&issue("OPEN", &[], &[])),
            }),
            dir,
            gh,
            branch,
        };
        world.answers(
            "RequiredChecks",
            &json!({"pullRequest": {"baseRef": {"refUpdateRule": null, "rules": page(&[])}}}),
        );
        world.has_remarks(&[]);
        world.has_open_ones(&[7]);
        world
    }

    fn by(login: &str, pushed_at: &str) -> World {
        let mut world = World::new();
        world.shown["author"] = user(login);
        world.gives(
            "activity",
            &json!([
                {"timestamp": LONG_AGO, "activity_type": "branch_creation", "actor": {"login": login}},
                {"timestamp": pushed_at, "activity_type": "push", "actor": {"login": login}},
            ]),
        );
        world
    }

    fn at(&self, folder: &str) -> PathBuf {
        self.dir.path().join(folder)
    }

    fn here(&self, args: &[&str]) -> String {
        git(&self.at("here"), args)
    }

    fn gives(&self, asked: &str, answer: &Value) {
        std::fs::write(self.at(asked), answer.to_string()).unwrap();
    }

    fn answers(&self, asked: &str, repository: &Value) {
        let answer = json!({"data": {"viewer": user("ada"), "repository": repository}});
        self.gives(asked, &answer);
    }

    fn has_remarks(&self, comments: &[Value]) {
        self.answers(
            "PullRequestStanding",
            &json!({"pullRequest": {
                "id": "PR_7", "url": URL, "state": "OPEN", "headRefOid": "x", "author": user("ada"),
                "reviewRequests": null, "latestReviews": null, "reviews": null,
            }}),
        );
        self.answers(
            "Remarks",
            &json!({"pullRequest": {
                "id": "PR_7", "isCrossRepository": false, "reviews": page(&[]), "comments": page(comments),
                "reviewThreads": page(&[]),
            }}),
        );
    }

    fn has_open_ones(&self, numbers: &[u64]) {
        let of = json!({"nameWithOwner": "o/r"});
        let open: Vec<Value> = numbers
            .iter()
            .map(|number| json!({"number": number, "baseRefName": "main", "headRepository": of}))
            .collect();
        self.gives(
            "PullRequestsOfBranch",
            &json!({"data": {"head": of, "repository": {"pullRequests": page(&open)}}}),
        );
    }

    fn others_push(&self, branch: &str, at: &str, file: &str, subject: &str) -> String {
        let writer = self.at("writer");
        git(&writer, &["switch", "-q", branch]);
        let made = commit(&writer, at, file, subject, subject);
        git(&writer, &["push", "-q", "origin", branch]);
        made
    }

    fn others_replace_the_branch(&self) -> String {
        let writer = self.at("writer");
        git(&writer, &["switch", "-q", self.branch]);
        git(&writer, &["reset", "-q", "--hard", "main"]);
        let made = commit(&writer, SINCE, "lamp.txt", "bright\n", "Light it anew");
        git(&writer, &["push", "-q", "--force", "origin", self.branch]);
        made
    }

    fn has_a_local_commit(&self) -> String {
        self.here(&["switch", "-q", self.branch]);
        let made = commit(
            &self.at("here"),
            SINCE,
            "mine.txt",
            "mine\n",
            "Never pushed",
        );
        self.here(&["switch", "-q", "main"]);
        made
    }

    fn called(&self, arguments: Value) -> Result<(String, String), String> {
        self.answers("PullRequestShown", &json!({"pullRequest": self.shown}));
        self.answers(
            "PullRequestBehind",
            &json!({"nameWithOwner": "o/r", "pullRequest": self.behind}),
        );
        let ToolFn::WithData(tool) = pulls::tool().call else {
            panic!("the tool needs no unit");
        };
        let root = self.at("here");
        let mut asked = json!({"verb": "resume"});
        for (name, value) in arguments.as_object().unwrap() {
            asked[name] = value.clone();
        }
        let answer = tool.call(
            &Checkout {
                root: &root,
                gh: &self.gh,
                state_dir: &self.at("state"),
                default_branch: &wf::DefaultBranch::default(),
                session: None,
                record: CheckRecord::none(),
                starting: &Starting::of(lane::Repo::new(&root)),
            },
            &asked,
        );
        let calls = std::fs::read_to_string(self.at("calls")).unwrap_or_default();
        assert!(
            !["mutation", " POST ", " PATCH "]
                .iter()
                .any(|write| calls.contains(write)),
            "it changes nothing on GitHub: {calls}"
        );
        let (mut own, mut outside) = (String::new(), String::new());
        for part in answer?.parts() {
            match part {
                AnswerPart::Own(words) => own.push_str(words),
                AnswerPart::Outside { text, .. } => outside.push_str(text),
            }
        }
        Ok((own, outside))
    }

    fn resumed(&self, arguments: Value) -> String {
        self.called(arguments).unwrap().0
    }

    fn resumes(&self) -> String {
        self.resumed(json!({"number": 7}))
    }

    fn head(&self) -> (String, String) {
        (
            self.here(&["branch", "--show-current"]),
            self.here(&["rev-parse", "HEAD"]),
        )
    }

    fn stays_on_main(&self) {
        assert_eq!(self.head().0, "main");
    }

    fn head_on_github(&self) -> String {
        self.shown["headRefOid"].as_str().unwrap().to_owned()
    }

    fn store(&self) -> store::Store {
        store::Store::open(
            &self.at("state").join(wf::DATABASE_FILE),
            uuid::Uuid::now_v7(),
        )
        .unwrap()
    }

    fn drops_the_unit(&self, unit: i64) {
        let mut store = self.store();
        let dropped = wf::Tracker::new(&mut store)
            .drop_unit(wf::UnitId(unit), "not wanted", LONG_AGO.parse().unwrap())
            .unwrap();
        assert_eq!(dropped.state.to_string(), "dropped");
    }

    fn unit_on(&self, branch: &str) -> i64 {
        let mut store = self.store();
        let at: Timestamp = LONG_AGO.parse().unwrap();
        let unit = wf::Tracker::new(&mut store)
            .add("Mend it", "", "issue-work", at)
            .unwrap();
        let changed = store
            .sql()
            .unwrap()
            .execute("UPDATE branch SET name = ?1", [branch])
            .unwrap();
        assert_eq!(changed, 1);
        unit.0
    }
}

fn says(said: &str, parts: &[&str]) {
    for part in parts {
        assert!(said.contains(part), "{part:?} is not in: {said}");
    }
}

#[test]
fn a_branch_is_checked_out_with_all_that_is_needed_to_go_on() {
    let world = World::new();
    world.others_push("main", SINCE, "other.txt", "Touch another file");
    let landed = world.others_push("main", SINCE, "lamp.txt", "Paint the lamp");
    world.has_remarks(&[json!({
        "id": "IC_1", "url": format!("{URL}#IC_1"), "body": "Is it tested?", "createdAt": SINCE,
        "author": user("bob"), "state": null,
    })]);
    let (said, outside) = world.called(json!({"number": 7})).unwrap();
    assert!(
        said.starts_with("Checked out its branch fix-lamp at "),
        "{said}"
    );
    assert_eq!(world.head(), (BRANCH.to_owned(), world.head_on_github()));
    says(
        &said,
        &[
            "It is for #5 \"The lamp is dark\"",
            "it is a draft: mark it ready",
            "Changed on origin/main in the 1 file it changes",
            &format!("- {} Paint the lamp", &landed[..9]),
            "#7 has 1 open remark.",
        ],
    );
    assert!(!said.contains("Touch another file"), "{said}");
    assert!(!said.contains("Not known"), "{said}");
    says(&outside, &["It lights the lamp.", "Is it tested?"]);
    assert_eq!(
        world.here(&["config", "branch.fix-lamp.merge"]),
        "refs/heads/fix-lamp"
    );
    says(
        &world.resumes(),
        &["where its branch fix-lamp is checked out"],
    );
}

#[test]
fn a_closed_issue_or_another_merged_pull_request_is_the_first_line() {
    let mut world = World::new();
    world.behind["closingIssuesReferences"] = closes(&issue("CLOSED", &[], &[]));
    let said = world.resumes();
    let first = said.lines().next().unwrap();
    says(
        first,
        &["The issue #5", "is closed as not planned", "10 days ago"],
    );

    let half = merged(9, "Half of it");
    let own = json!({"number": 7, "url": URL, "state": "MERGED", "mergedAt": SINCE});
    let open = json!({"number": 8, "url": "u", "state": "OPEN", "mergedAt": null});
    for (closing, naming) in [
        (vec![half.clone()], vec![half.clone()]),
        (vec![own], vec![json!({}), open, half]),
    ] {
        world.behind["closingIssuesReferences"] = closes(&issue("OPEN", &closing, &naming));
        let said = world.resumes();
        let first = said.lines().next().unwrap();
        says(
            first,
            &[
                "Pull request #9 \"Half of it\"",
                "issue #5 too",
                "was merged",
            ],
        );
        assert_eq!(said.matches("was merged").count(), 1, "{said}");
    }
    assert_eq!(world.head().0, BRANCH);
}

#[test]
fn an_issue_that_only_the_description_names_counts_too() {
    let mut world = World::new();
    world.behind["body"] = json!("Part of #5, after #6.");
    world.behind["closingIssuesReferences"] = json!({"totalCount": 0, "nodes": []});
    world.answers(
        "IssuesNamedByPullRequest",
        &json!({"i5": issue("CLOSED", &[], &[]), "i6": {"__typename": "PullRequest"}}),
    );
    let said = world.resumes();
    assert!(said.starts_with("The issue #5"), "{said}");
}

#[test]
fn a_local_branch_with_commits_of_its_own_is_described_until_the_session_chooses() {
    let world = World::new();
    let mine = world.has_a_local_commit();
    let theirs = world.others_push(BRANCH, SINCE, "theirs.txt", "Pushed since");
    let said = world.resumes();
    says(
        &said,
        &[
            "The local branch fix-lamp",
            &format!("- {} Never pushed", &mine[..9]),
            &format!("- {} Pushed since", &theirs[..9]),
            "Nothing was checked out",
            "from: local or from: remote",
        ],
    );
    world.stays_on_main();
    assert_eq!(world.here(&["rev-parse", BRANCH]), mine);

    let said = world.resumed(json!({"number": 7, "from": "local"}));
    assert_eq!(world.head(), (BRANCH.to_owned(), mine.clone()));
    says(&said, &["Checked out its branch fix-lamp"]);

    let said = world.resumed(json!({"number": 7, "from": "remote"}));
    assert_eq!(world.head(), (BRANCH.to_owned(), theirs));
    let kept = format!("fix-lamp-kept-{}", &mine[..9]);
    says(&said, &[&kept]);
    assert_eq!(world.here(&["rev-parse", &kept]), mine);
}

#[test]
fn a_local_branch_that_is_only_behind_moves_up_and_one_in_another_tree_is_left_alone() {
    let world = World::new();
    world.here(&["branch", "-q", BRANCH, "origin/fix-lamp"]);
    let first = world.others_push(BRANCH, SINCE, "more.txt", "More");
    world.resumes();
    assert_eq!(world.head(), (BRANCH.to_owned(), first.clone()));

    world.here(&["switch", "-q", "main"]);
    let beside = world.at("beside").display().to_string();
    world.here(&["worktree", "add", "-q", &beside, BRANCH]);
    world.others_push(BRANCH, SINCE, "again.txt", "Again");
    let said = world.resumes();
    says(&said, &[&beside, "It lacks 1 commit of the remote's"]);
    world.stays_on_main();
    assert_eq!(world.here(&["rev-parse", BRANCH]), first);
}

#[test]
fn a_forced_push_is_told_with_the_commits_that_only_this_checkout_has() {
    let world = World::new();
    let old = world.head_on_github();
    let new = world.others_replace_the_branch();
    let said = world.resumes();
    says(
        &said,
        &[
            "origin/fix-lamp was pushed with force since it was last fetched here",
            &format!(
                "Only this checkout still has 1 commit:\n  - {} Light the lamp",
                &old[..9]
            ),
        ],
    );
    assert_eq!(world.head(), (BRANCH.to_owned(), new));
}

#[test]
fn a_colleagues_pull_request_says_whose_it_is_and_waits_when_they_pushed_today() {
    let world = World::by("bob", SINCE);
    let said = world.resumes();
    says(
        &said,
        &["It is the pull request of bob, who last pushed to it 10 days ago"],
    );
    assert_eq!(world.head().0, BRANCH);

    let world = World::by("bob", TODAY);
    let said = world.resumes();
    says(
        &said,
        &["bob, who last pushed to it 3 hours ago", "anyway: true"],
    );
    world.stays_on_main();
    world.resumed(json!({"number": 7, "anyway": true}));
    assert_eq!(world.head().0, BRANCH);
}

#[test]
fn when_pushes_cannot_be_read_the_newest_commit_stands_in_for_them() {
    let mut world = World::by("bob", LONG_AGO);
    std::fs::remove_file(world.at("activity")).unwrap();
    world.behind["commits"]["nodes"][0]["commit"]["committedDate"] = json!(TODAY);
    let said = world.resumes();
    says(
        &said,
        &[
            "could not be read",
            "Its newest commit was made 3 hours ago",
        ],
    );
    world.stays_on_main();
}

#[test]
fn a_pull_request_from_a_fork_is_described_and_never_checked_out() {
    let mut world = World::by("bob", LONG_AGO);
    world.behind["isCrossRepository"] = json!(true);
    world.behind["headRepository"] = json!({"nameWithOwner": "bob/r"});
    let head = world.head_on_github();
    let origin = world.at("origin.git");
    git(&origin, &["update-ref", "refs/pull/7/head", &head]);
    git(&origin, &["update-ref", "-d", "refs/heads/fix-lamp"]);
    world.others_push("main", SINCE, "lamp.txt", "Paint the lamp");
    for arguments in [
        json!({"number": 7}),
        json!({"number": 7, "anyway": true, "tree": true, "from": "remote"}),
    ] {
        let said = world.resumed(arguments);
        says(
            &said,
            &["the fork bob/r", "only described", "Paint the lamp"],
        );
        world.stays_on_main();
        assert_eq!(world.here(&["branch", "--list", BRANCH]), "");
    }
}

#[test]
fn an_unpushed_branch_of_a_unit_is_refused_with_take_as_the_way_to_go_on() {
    let world = World::new();
    let unit = world.unit_on("wf/unit-mine");
    world.has_open_ones(&[]);
    world.here(&["branch", "-q", "wf/unit-mine", "main"]);
    let take = format!("call take with unit {unit}");
    let refused = world.called(json!({"branch": "wf/unit-mine"})).unwrap_err();
    says(&refused, &["belongs to unit", &take]);
    world.here(&["switch", "-q", "wf/unit-mine"]);
    says(&world.called(json!({})).unwrap_err(), &[&take]);

    let mut world = World::new();
    let pushed = "wf/unit-pushed";
    let unit = world.unit_on(pushed);
    let head = world.head_on_github();
    git(
        &world.at("origin.git"),
        &["update-ref", "refs/heads/wf/unit-pushed", &head],
    );
    world.shown["headRefName"] = json!(pushed);
    let said = world.resumes();
    says(
        &said,
        &["Its branch belongs to unit", "Nothing was checked out"],
    );
    world.here(&["switch", "-q", "-c", pushed, &head]);
    commit(&world.at("here"), SINCE, "mine.txt", "mine", "Never pushed");
    world.here(&["switch", "-q", "main"]);
    let refused = world.called(json!({"number": 7, "anyway": true}));
    says(
        &refused.unwrap_err(),
        &[&format!("call take with unit {unit}")],
    );
    world.stays_on_main();
}

const OF_THE_FORCED_PUSH: &str =
    "origin/wf/unit-lamp was pushed with force since it was last fetched here";

fn each_way_to_ask() -> [Value; 3] {
    [
        json!({"number": 7}),
        json!({"branch": UNITS_BRANCH}),
        json!({}),
    ]
}

#[test]
fn a_forced_push_to_a_units_branch_is_told_by_number_and_by_branch() {
    for arguments in [json!({"number": 7}), json!({"branch": UNITS_BRANCH})] {
        let world = World::on(UNITS_BRANCH);
        let unit = world.unit_on(UNITS_BRANCH);
        let old = world.head_on_github();
        world.others_replace_the_branch();
        let said = world.resumed(arguments);
        says(
            &said,
            &[
                OF_THE_FORCED_PUSH,
                &format!("- {} Light the lamp", &old[..9]),
                &format!("call take with unit {unit}"),
            ],
        );
        world.stays_on_main();
    }
}

#[test]
fn a_forced_push_to_a_units_branch_is_told_when_no_pull_request_is_found() {
    let world = World::on(UNITS_BRANCH);
    world.unit_on(UNITS_BRANCH);
    world.has_open_ones(&[]);
    let old = world.head_on_github();
    world.others_replace_the_branch();
    let refused = world.called(json!({"branch": UNITS_BRANCH})).unwrap_err();
    says(
        &refused,
        &[
            "no open pull request comes from the branch wf/unit-lamp",
            OF_THE_FORCED_PUSH,
            &format!("- {} Light the lamp", &old[..9]),
        ],
    );
}

#[test]
fn a_units_local_branch_at_the_commit_a_forced_push_replaced_is_not_called_unpushed() {
    for arguments in each_way_to_ask() {
        let world = World::on(UNITS_BRANCH);
        let unit = world.unit_on(UNITS_BRANCH);
        let old = world.head_on_github();
        world.here(&["switch", "-q", UNITS_BRANCH]);
        world.others_replace_the_branch();
        for told in [true, false] {
            let refused = world.called(arguments.clone()).unwrap_err();
            says(
                &refused,
                &[
                    &format!("call take with unit {unit}"),
                    &format!("- {} Light the lamp", &old[..9]),
                ],
            );
            assert_eq!(refused.contains(OF_THE_FORCED_PUSH), told, "{refused}");
            assert!(!refused.contains("never pushed"), "{refused}");
        }
        assert_eq!(world.head(), (UNITS_BRANCH.to_owned(), old));
    }
}

#[test]
fn a_branch_of_a_unit_that_is_over_is_the_sessions_to_choose_from() {
    for arguments in each_way_to_ask() {
        let world = World::on(UNITS_BRANCH);
        let unit = world.unit_on(UNITS_BRANCH);
        world.drops_the_unit(unit);
        let mine = world.has_a_local_commit();
        world.here(&["switch", "-q", UNITS_BRANCH]);
        let said = world.resumed(arguments.clone());
        says(
            &said,
            &[
                &format!("- {} Never pushed", &mine[..9]),
                "from: local or from: remote",
            ],
        );
        assert!(!said.contains("call take"), "{said}");
        let mut chosen = arguments;
        chosen["from"] = json!("remote");
        world.resumed(chosen);
        assert_eq!(
            world.head(),
            (UNITS_BRANCH.to_owned(), world.head_on_github())
        );
    }
}

#[test]
fn a_checkout_with_uncommitted_changes_stays_and_a_new_work_tree_takes_the_branch() {
    let world = World::new();
    std::fs::write(world.at("here/lamp.txt"), "edited").unwrap();
    let said = world.resumed(json!({"branch": BRANCH}));
    says(
        &said,
        &["uncommitted changes", "tree: true", "#7 (Fix the lamp)"],
    );
    world.stays_on_main();
    let said = world.resumed(json!({"number": 7, "tree": true}));
    let tree = world.at("here-fix-lamp");
    says(&said, &[&tree.display().to_string()]);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), world.head_on_github());
    world.stays_on_main();
}

#[test]
fn a_merged_pull_request_is_checked_out_only_when_the_session_insists() {
    let mut world = World::new();
    world.shown["state"] = json!("MERGED");
    world.behind["mergedAt"] = json!(SINCE);
    let said = world.resumes();
    assert!(
        said.starts_with("It is merged already, 10 days ago"),
        "{said}"
    );
    world.stays_on_main();
    world.resumed(json!({"number": 7, "anyway": true}));
    assert_eq!(world.head().0, BRANCH);
}

#[test]
fn a_remote_that_does_not_answer_leaves_everything_where_it_is_and_the_rest_is_said() {
    let world = World::new();
    std::fs::rename(world.at("origin.git"), world.at("gone")).unwrap();
    let said = world.resumes();
    says(
        &said,
        &[
            "its branch could not be fetched",
            "Not known: what changed on the base",
            "it is a draft",
        ],
    );
    world.stays_on_main();
}
