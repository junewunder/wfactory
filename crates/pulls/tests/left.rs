#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use pulls::{Kind, LeftHalfway, LeftOne, OfUnits, Stands, left};
use serde_json::{Value, json};
use wf::{AnswerPart, CheckRecord, Checkout, Gh, Starting, Timestamp, ToolFn};

const OWN: &str = "OwnPullRequests";
const OF_BRANCHES: &str = "PullRequestsOfBranches";
const LONG_AGO: &str = "2026-01-01T12:00:00Z";
const LAST_WEEK: &str = "2026-02-20T12:00:00Z";
const TODAY: &str = "2026-03-01T08:00:00Z";
const LANE_CLAIM: &str = "Take o/r#3\n\nWf-Claim: github:o/r#3\nWf-Claimed-By: lane-1 a";
const SESSION_CLAIM: &str =
    "Start o/r#4\n\nWf-Claim: github:o/r#4\nWf-Claimed-By: a-shell a\nWf-Started-By: ada";

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
}

fn now() -> Timestamp {
    "2026-03-01T12:00:00Z".parse().unwrap()
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let answers = dir.path().join("answers");
        std::fs::create_dir(&answers).unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\necho \"$*\" >> calls\nfor query in {OWN} {OF_BRANCHES} PullRequestShown RequiredChecks; do\n  case \"$*\" in *\"query $query(\"*) asked=$query;; esac\ndone\nfor given in \"$@\"; do\n  case \"$given\" in number=*) asked=$asked.${{given#number=}};; esac\ndone\nif [ ! -f \"$asked\" ]; then echo \"error connecting to api.github.com\" >&2; exit 1; fi\nexec cat \"$asked\"\n",
                answers.display()
            ),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(now()))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let world = World { dir, gh };
        world.git_in(
            world.dir.path(),
            &["init", "-q", "--bare", "-b", "main", "o.git"],
        );
        world.git_in(world.dir.path(), &["init", "-q", "-b", "main", "r"]);
        let origin = world.dir.path().join("o.git").display().to_string();
        world.git(&["remote", "add", "origin", &origin]);
        world.commit("start.txt", "start", LONG_AGO);
        world.git(&["push", "-q", "origin", "main"]);
        world.own(&[]);
        world.of_branches(&[]);
        world
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("r")
    }

    fn git_at(&self, dir: &Path, at: &str, args: &[&str]) -> String {
        let ran = Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .env("GIT_COMMITTER_DATE", at)
            .env("GIT_AUTHOR_DATE", at)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        self.git_at(dir, LONG_AGO, args)
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.root(), args)
    }

    fn commit(&self, file: &str, text: &str, at: &str) -> String {
        std::fs::write(self.root().join(file), text).unwrap();
        self.git(&["add", file]);
        self.git_at(&self.root(), at, &["commit", "-q", "-m", file]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn branch(&self, name: &str, files: &[(&str, &str)]) -> String {
        self.git(&["switch", "-q", "-c", name, "main"]);
        for (file, at) in files {
            self.commit(file, file, at);
        }
        let commit = self.git(&["rev-parse", "HEAD"]);
        self.git(&["switch", "-q", "main"]);
        commit
    }

    fn claimed(&self, name: &str, claim: &str) {
        self.git(&["switch", "-q", "-c", name, "main"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", claim]);
        self.commit("claimed.txt", name, LAST_WEEK);
        self.git(&["switch", "-q", "main"]);
    }

    fn squashed_on_main(&self, claim: &str) {
        std::fs::write(self.root().join("landed.txt"), claim).unwrap();
        self.git(&["add", "landed.txt"]);
        let message = format!("Mend the lamp (#2)\n\n* {claim}\n\n* Mend it");
        self.git(&["commit", "-q", "-m", &message]);
        self.git(&["push", "-q", "origin", "main"]);
    }

    fn tree(&self, name: &str, args: &[&str]) -> PathBuf {
        let path = self.dir.path().canonicalize().unwrap().join(name);
        let shown = path.display().to_string();
        let args = [&["worktree", "add", "-q", &shown], args].concat();
        self.git(&args);
        path
    }

    fn answers(&self, asked: &str, answer: &Value) {
        let place = self.dir.path().join("answers").join(asked);
        std::fs::write(place, answer.to_string()).unwrap();
    }

    fn own(&self, open: &[Value]) {
        self.answers(
            OWN,
            &json!({"data": {
                "repository": {"nameWithOwner": "o/r"},
                "viewer": {"pullRequests": page(open)},
            }}),
        );
    }

    fn of_branches(&self, each: &[(&str, Value)]) {
        let mut found = json!({});
        for (alias, pull_request) in each {
            found[alias] = json!({"nodes": [pull_request]});
        }
        self.answers(OF_BRANCHES, &json!({"data": {"repository": found}}));
    }

    fn shows(&self, number: u64, changes: Value) {
        let mut pull_request = json!({
            "id": format!("PR_{number}"), "number": number, "url": url(number), "title": "Fix the lamp",
            "body": "", "state": "OPEN", "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            "reviewDecision": null, "headRefOid": "c1", "headRefName": "lamp", "baseRefName": "main",
            "baseRef": {"target": {"oid": "b1"}}, "author": {"__typename": "User", "login": "ada"},
            "reviewRequests": page(&[]), "latestOpinionatedReviews": page(&[]), "reviewThreads": page(&[]),
            "commits": {"nodes": []},
        });
        for (field, value) in changes.as_object().unwrap() {
            pull_request[field] = value.clone();
        }
        self.answers(
            &format!("PullRequestShown.{number}"),
            &json!({"data": {"viewer": {"login": "ada"}, "repository": {"pullRequest": pull_request}}}),
        );
        self.answers(
            &format!("RequiredChecks.{number}"),
            &json!({"data": {"repository": {"pullRequest": {"baseRef": {"refUpdateRule": null, "rules": page(&[])}}}}}),
        );
    }

    fn no_network(&self) {
        std::fs::remove_dir_all(self.dir.path().join("answers")).unwrap();
        std::fs::create_dir(self.dir.path().join("answers")).unwrap();
    }

    fn asked<T>(&self, ask: impl FnOnce(&Checkout<'_>) -> T) -> T {
        let root = self.root();
        ask(&Checkout {
            root: &root,
            gh: &self.gh,
            state_dir: &self.dir.path().join("state"),
            default_branch: &wf::DefaultBranch::default(),
            session: None,
            record: CheckRecord::none(),
            starting: &Starting::of(lane::Repo::new(&root)),
        })
    }

    fn left(&self) -> LeftHalfway {
        self.asked(left).unwrap()
    }

    fn everything_kept(&self) -> String {
        let root = self.root();
        [
            self.git(&["for-each-ref"]),
            self.git(&["worktree", "list", "--porcelain"]),
            self.git(&["status", "--porcelain"]),
            self.git_in(&root.with_file_name("o.git"), &["for-each-ref"]),
        ]
        .join("\n")
    }
}

fn url(number: u64) -> String {
    format!("https://github.com/o/r/pull/{number}")
}

fn page(nodes: &[Value]) -> Value {
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn own_one(number: u64, branch: &str, is_draft: bool, created: &str, latest: &str) -> Value {
    json!({
        "number": number, "url": url(number), "isDraft": is_draft, "createdAt": created, "headRefName": branch,
        "baseRepository": {"nameWithOwner": "o/r"},
        "first": {"nodes": [{"commit": {"message": "Mend it"}}]},
        "latest": {"nodes": [{"commit": {"committedDate": latest}}]},
    })
}

fn of_branch(number: u64, state: &str, head: &str) -> Value {
    json!({"number": number, "state": state, "headRefOid": head, "commits": {"nodes": [{"commit": {"oid": head}}]}})
}

fn names(left: &LeftHalfway) -> Vec<(Stands, String)> {
    let name = |one: &LeftOne| match &one.kind {
        Kind::Branch { name, .. } => name.clone(),
        Kind::WorkTree { path } => path.file_name().unwrap().to_string_lossy().into_owned(),
        Kind::PullRequest { number, .. } => format!("#{number}"),
    };
    left.left
        .iter()
        .map(|one| (one.stands, name(one)))
        .collect()
}

fn listed(expected: &[(Stands, &str)]) -> Vec<(Stands, String)> {
    expected
        .iter()
        .map(|(stands, name)| (*stands, (*name).to_owned()))
        .collect()
}

#[test]
fn work_only_here_comes_first_then_your_turn_then_others_then_what_is_finished_and_nothing_changes()
{
    let world = World::new();
    world.branch("done", &[]);
    world.branch("unpushed", &[("a.txt", LONG_AGO), ("b.txt", LAST_WEEK)]);
    world.branch("pushed", &[("c.txt", LAST_WEEK)]);
    world.git(&["push", "-q", "origin", "pushed"]);
    let dirty = world.tree("dirty", &["--detach"]);
    std::fs::write(dirty.join("notes.txt"), "notes").unwrap();
    std::fs::write(dirty.join("start.txt"), "changed").unwrap();
    world.own(&[
        own_one(7, "lamp", false, LAST_WEEK, LAST_WEEK),
        own_one(8, "bulb", false, LAST_WEEK, LAST_WEEK),
    ]);
    world.shows(7, json!({"reviewDecision": "REVIEW_REQUIRED", "reviewRequests": page(&[json!({"requestedReviewer": {"__typename": "User", "login": "bob"}})])}));
    world.shows(8, json!({"mergeable": "CONFLICTING"}));

    let before = world.everything_kept();
    let left = world.left();
    assert_eq!(world.everything_kept(), before);
    let calls = std::fs::read_to_string(world.dir.path().join("answers/calls")).unwrap();
    assert!(
        !calls.contains("mutation") && calls.lines().all(|call| call.starts_with("api graphql ")),
        "{calls}"
    );

    let found = names(&left);
    assert_eq!(
        found[..2],
        listed(&[(Stands::OnlyHere, "unpushed"), (Stands::OnlyHere, "dirty")])
    );
    let mut yours = found[2..4].to_vec();
    yours.sort();
    assert_eq!(
        yours,
        listed(&[(Stands::YourTurn, "#8"), (Stands::YourTurn, "pushed")])
    );
    assert_eq!(
        found[4..],
        listed(&[(Stands::WaitsForOthers, "#7"), (Stands::Finished, "done")])
    );

    let unpushed = &left.left[0];
    assert_eq!(unpushed.commits_only_here, 2);
    assert_eq!(unpushed.at, LAST_WEEK.parse().unwrap());
    assert_eq!(unpushed.age, "9 days");
    assert_eq!(
        unpushed.summary,
        "2 commits that are on no remote, the last made 2026-02-20"
    );
    assert_eq!(unpushed.next, "git push -u origin unpushed");
    assert_eq!(left.left[1].files, ["start.txt", "notes.txt"]);
    assert!(left.left[1].summary.contains("start.txt, notes.txt"));
    assert!(
        left.left[4].summary.contains("the reviewer bob"),
        "{left:?}"
    );
    assert_eq!(left.left[5].next, "git branch -D done");
    let human = left.human();
    assert!(
        human.starts_with("Only on this machine:\n- the branch unpushed, 9 days old: 2 commits"),
        "{human}"
    );
    assert!(left.unread.is_empty());
}

#[test]
fn a_squashed_branch_is_finished_with_and_without_network_and_its_command_removes_it() {
    let world = World::new();
    let commit = world.branch("squashed", &[("a.txt", LONG_AGO), ("b.txt", LAST_WEEK)]);
    let tree = world.tree("its-tree", &["squashed"]);
    world.git(&["merge", "-q", "--squash", "squashed"]);
    world.git(&["commit", "-q", "-m", "Both (#5)"]);
    world.commit("later.txt", "later", TODAY);
    world.git(&["push", "-q", "origin", "main"]);
    let is_unmerged_by_ancestry = world.git(&["branch", "--no-merged", "main"]);
    assert!(is_unmerged_by_ancestry.contains("squashed"));
    assert_eq!(
        names(&world.left()),
        listed(&[(Stands::Finished, "squashed")])
    );

    world.commit("a.txt", "main went on with the same file", TODAY);
    world.git(&["push", "-q", "origin", "main"]);
    world.of_branches(&[("b0", of_branch(5, "MERGED", &commit))]);
    let left = world.left();
    assert_eq!(names(&left), listed(&[(Stands::Finished, "squashed")]));
    assert_eq!(left.left[0].summary, "#5 merged it");
    let ran = Command::new("sh")
        .args(["-c", &left.left[0].next])
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert!(!tree.exists());
    assert_eq!(names(&world.left()), []);
}

#[test]
fn commits_made_after_the_merge_are_work_and_counted_alone() {
    let world = World::new();
    let merged = world.branch("lamp", &[("a.txt", LONG_AGO)]);
    world.git(&["switch", "-q", "lamp"]);
    world.commit("follow-up.txt", "more", TODAY);
    world.git(&["switch", "-q", "main"]);
    world.of_branches(&[("b0", of_branch(5, "MERGED", &merged))]);
    let left = world.left();
    assert_eq!(names(&left), listed(&[(Stands::OnlyHere, "lamp")]));
    assert_eq!(left.left[0].commits_only_here, 1);
}

#[test]
fn a_merge_on_github_that_took_a_later_commit_too_still_finishes_the_branch_here() {
    let world = World::new();
    let commit = world.branch("lamp", &[("a.txt", LONG_AGO)]);
    let mut merged = of_branch(5, "MERGED", &commit);
    merged["headRefOid"] = json!("5555555555555555555555555555555555555555");
    world.of_branches(&[("b0", merged)]);
    assert_eq!(names(&world.left()), listed(&[(Stands::Finished, "lamp")]));
}

#[test]
fn work_that_was_taken_out_again_is_not_called_finished() {
    let world = World::new();
    world.git(&["switch", "-q", "-c", "tried"]);
    world.commit("start.txt", "tried", LONG_AGO);
    world.commit("start.txt", "start", LAST_WEEK);
    world.git(&["switch", "-q", "main"]);
    assert_eq!(names(&world.left()), listed(&[(Stands::OnlyHere, "tried")]));
}

#[test]
fn a_draft_with_no_commit_for_two_weeks_is_stopped_and_one_pushed_today_is_not() {
    let world = World::new();
    world.own(&[
        own_one(1, "one", true, LONG_AGO, "2026-02-15T12:00:00Z"),
        own_one(2, "two", true, LONG_AGO, "2026-02-15T12:00:01Z"),
        own_one(3, "three", true, LONG_AGO, TODAY),
        own_one(4, "four", true, TODAY, LONG_AGO),
        own_one(5, "five", false, LONG_AGO, LONG_AGO),
    ]);
    for number in 1..=5 {
        world.shows(number, json!({"isDraft": number < 5}));
    }
    let left = world.left();
    let stopped: Vec<String> = left
        .left
        .iter()
        .filter(|one| one.is_stopped)
        .map(|one| one.summary.clone())
        .collect();
    assert_eq!(
        stopped,
        [
            "stopped, a draft with no commit for 14 days: (Fix the lamp) it is a draft: mark it ready"
        ]
    );
    assert_eq!(left.human().matches("stopped").count(), 1);
    assert!(left.left.iter().all(|one| one.stands == Stands::YourTurn));
}

#[test]
fn what_is_of_units_is_only_counted_and_what_a_session_started_is_listed() {
    let world = World::new();
    world.claimed("wf/github-o-r-3", LANE_CLAIM);
    world.claimed("wf/github-o-r-4", SESSION_CLAIM);
    world.branch("wf/unit-ab12-9", &[("a.txt", LONG_AGO)]);
    std::fs::create_dir(world.dir.path().join("state")).unwrap();
    let of_a_unit = world.tree("state/unit-3-a1", &["wf/github-o-r-3"]);
    std::fs::write(of_a_unit.join("half.txt"), "half").unwrap();
    let mut of_the_unit = own_one(3, "wf/github-o-r-3", true, LONG_AGO, LONG_AGO);
    of_the_unit["first"] = json!({"nodes": [{"commit": {"message": LANE_CLAIM}}]});
    world.own(&[of_the_unit]);
    let left = world.left();
    assert_eq!(
        names(&left),
        listed(&[(Stands::OnlyHere, "wf/github-o-r-4")])
    );
    assert_eq!(
        left.of_units,
        OfUnits {
            branches: 2,
            work_trees: 1,
            pull_requests: 1
        }
    );
    let human = left.human();
    let line = "Left out, since they are of units, which the lanes look after: 2 branches, 1 work tree and 1 open pull request.";
    assert_eq!(
        human
            .lines()
            .filter(|said| said.contains("of units"))
            .collect::<Vec<_>>(),
        [line]
    );
}

#[test]
fn a_lanes_claim_squashed_into_main_does_not_hide_a_persons_branch_that_holds_no_claim() {
    let world = World::new();
    world.squashed_on_main(LANE_CLAIM);
    world.branch("wf/github-o-r-9", &[("mine.txt", TODAY)]);
    world.branch("wf/github-o-r-3", &[("again.txt", LAST_WEEK)]);
    world.branch("wf/github-o-r-8", &[]);
    let left = world.left();
    assert_eq!(
        names(&left),
        listed(&[
            (Stands::OnlyHere, "wf/github-o-r-9"),
            (Stands::OnlyHere, "wf/github-o-r-3"),
            (Stands::Finished, "wf/github-o-r-8"),
        ])
    );
    assert_eq!(left.of_units, OfUnits::default());
}

#[test]
fn a_sessions_claim_squashed_into_main_does_not_list_a_units_branch_that_holds_no_claim() {
    let world = World::new();
    world.squashed_on_main(SESSION_CLAIM);
    world.branch("wf/unit-ab12-9", &[("a.txt", LAST_WEEK)]);
    world.branch("wf/unit-ab12-10", &[]);
    let left = world.left();
    assert_eq!(names(&left), []);
    assert_eq!(left.of_units.branches, 2);
}

#[test]
fn a_units_branch_stays_left_out_once_main_holds_its_claim() {
    let world = World::new();
    world.claimed("wf/github-o-r-3", LANE_CLAIM);
    world.git(&["merge", "-q", "--ff-only", "wf/github-o-r-3"]);
    world.squashed_on_main(SESSION_CLAIM);
    let left = world.left();
    assert_eq!(names(&left), []);
    assert_eq!(left.of_units.branches, 1);

    world.claimed("wf/github-o-r-5", &LANE_CLAIM.replace("#3", "#5"));
    let merge = ["merge", "-q", "--no-ff", "-m", "Merge", "wf/github-o-r-5"];
    world.git(&merge);
    world.git(&["push", "-q", "origin", "main"]);
    let left = world.left();
    assert_eq!(names(&left), []);
    assert_eq!(left.of_units.branches, 2);
}

#[test]
fn a_branch_started_from_another_is_offered_a_push_under_its_own_name_only() {
    let world = World::new();
    world.branch("lamp", &[("a.txt", LONG_AGO)]);
    world.git(&["push", "-q", "origin", "lamp"]);
    for (name, from) in [
        ("from-remote", "origin/lamp"),
        ("from-main", "origin/main"),
        ("from-local", "lamp"),
    ] {
        world.git(&["switch", "-q", "-c", name, "--track", from]);
        world.commit(name, name, TODAY);
        world.git(&["switch", "-q", "main"]);
    }
    let left = world.left();
    let mut offered: Vec<&str> = left
        .left
        .iter()
        .filter(|one| one.stands == Stands::OnlyHere)
        .map(|one| one.next.as_str())
        .collect();
    offered.sort_unstable();
    assert_eq!(
        offered,
        [
            "git push -u origin from-local:from-local",
            "git push -u origin from-main:from-main",
            "git push -u origin from-remote:from-remote",
        ]
    );

    world.git(&["config", "push.default", "upstream"]);
    let others = || {
        [
            world.git(&["rev-parse", "lamp"]),
            world.git(&["ls-remote", "origin", "lamp", "main"]),
        ]
    };
    let before = others();
    for push in offered {
        let words: Vec<&str> = push.split(' ').skip(1).collect();
        world.git(&words);
    }
    assert_eq!(others(), before);
}

#[test]
fn a_branch_pushed_under_its_own_name_is_not_taken_for_the_one_it_started_from() {
    let world = World::new();
    world.branch("lamp", &[("a.txt", LONG_AGO)]);
    world.git(&["push", "-q", "origin", "lamp"]);
    world.git(&["switch", "-q", "-c", "follow-up", "--track", "origin/lamp"]);
    world.commit("b.txt", "b", TODAY);
    world.git(&["push", "-q", "origin", "follow-up:follow-up"]);
    world.git(&["switch", "-q", "main"]);
    world.own(&[own_one(7, "lamp", false, TODAY, TODAY)]);
    world.shows(7, json!({}));
    let left = world.left();
    let follow_up = left
        .left
        .iter()
        .find(|one| matches!(&one.kind, Kind::Branch { name, .. } if name == "follow-up"))
        .unwrap();
    assert_eq!(follow_up.stands, Stands::YourTurn);
    assert_eq!(follow_up.next, "gh pr create --head follow-up");
}

#[test]
fn without_network_the_local_part_is_given_and_the_rest_is_called_unread() {
    let world = World::new();
    world.branch("unpushed", &[("a.txt", LONG_AGO)]);
    world.branch("pushed", &[("b.txt", LONG_AGO)]);
    world.git(&["push", "-q", "origin", "pushed"]);
    world.branch("done", &[]);
    world.no_network();
    let left = world.left();
    assert_eq!(
        names(&left),
        listed(&[
            (Stands::OnlyHere, "unpushed"),
            (Stands::YourTurn, "pushed"),
            (Stands::Finished, "done"),
        ])
    );
    assert!(
        left.left[1]
            .summary
            .contains("whether a pull request holds it is unread")
    );
    assert_eq!(left.unread.len(), 1);
    assert!(
        left.human().contains("\nUnread: the pull requests"),
        "{}",
        left.human()
    );
}

#[test]
fn open_pull_requests_stay_listed_when_only_those_of_the_branches_cannot_be_read() {
    let world = World::new();
    world.own(&[own_one(7, "lamp", false, TODAY, TODAY)]);
    world.shows(7, json!({}));
    std::fs::remove_file(world.dir.path().join("answers").join(OF_BRANCHES)).unwrap();
    world.branch("unpushed", &[("a.txt", LONG_AGO)]);
    let left = world.left();
    assert_eq!(
        names(&left),
        listed(&[(Stands::OnlyHere, "unpushed"), (Stands::YourTurn, "#7")])
    );
    assert_eq!(left.left[1].next, "gh pr merge 7", "{left:?}");
    assert_eq!(left.unread.len(), 1);
}

#[test]
fn a_branch_with_a_pull_request_is_listed_only_for_what_it_does_not_hold() {
    let world = World::new();
    let theirs = world.branch("theirs", &[("a.txt", LONG_AGO)]);
    world.branch("mine", &[("b.txt", LONG_AGO)]);
    world.git(&["push", "-q", "origin", "mine"]);
    let closed = world.branch("closed", &[("c.txt", LONG_AGO)]);
    world.own(&[own_one(7, "mine", false, TODAY, TODAY)]);
    world.shows(7, json!({}));
    world.of_branches(&[
        ("b0", of_branch(9, "CLOSED", &closed)),
        ("b2", of_branch(8, "OPEN", &theirs)),
    ]);
    let left = world.left();
    assert_eq!(
        names(&left),
        listed(&[(Stands::YourTurn, "#7"), (Stands::YourTurn, "closed")])
    );
    assert!(
        left.left[1]
            .summary
            .contains("#9 from it was closed without merging")
    );

    world.git(&["switch", "-q", "mine"]);
    world.commit("more.txt", "more", TODAY);
    std::fs::write(world.root().join("open.txt"), "open").unwrap();
    let first = &world.left().left[0];
    assert_eq!(
        (first.commits_only_here, first.files.as_slice()),
        (1, &[String::from("open.txt")][..])
    );
}

#[test]
fn a_strangers_merged_pull_request_from_a_branch_of_the_same_name_finishes_nothing() {
    let world = World::new();
    world.branch("patch-1", &[("a.txt", LONG_AGO)]);
    let other = "5555555555555555555555555555555555555555";
    world.of_branches(&[("b0", of_branch(5, "MERGED", other))]);
    assert_eq!(
        names(&world.left()),
        listed(&[(Stands::OnlyHere, "patch-1")])
    );
}

#[test]
fn a_work_tree_on_no_branch_keeps_its_commits_and_a_finished_one_names_the_ignored_files_it_takes_along()
 {
    let world = World::new();
    world.commit(".gitignore", ".env\n", LONG_AGO);
    world.git(&["push", "-q", "origin", "main"]);
    let loose = world.tree("loose", &["--detach"]);
    world.git_at(
        &loose,
        LAST_WEEK,
        &["commit", "-q", "--allow-empty", "-m", "loose"],
    );
    let spent = world.tree("spent", &["--detach"]);
    std::fs::write(spent.join(".env"), "KEY=1").unwrap();
    let inside = world.tree("r/inside", &["--detach"]);
    let left = world.left();
    let found = names(&left);
    assert_eq!(found[0], (Stands::OnlyHere, String::from("loose")));
    assert!(left.left[0].next.starts_with("git branch kept-"));
    assert_eq!(
        found.len(),
        3,
        "a tree inside the checkout is no change of it: {left:?}"
    );
    let of = |tree: &Path| {
        let kind = Kind::WorkTree {
            path: tree.to_path_buf(),
        };
        left.left.iter().find(|one| one.kind == kind).unwrap()
    };
    assert!(
        of(&spent)
            .summary
            .ends_with("deletes what git ignores there: .env")
    );
    assert!(!of(&inside).summary.contains("ignores"));
}

#[test]
fn unpushed_commits_on_the_default_branch_are_shown_and_never_offered_for_deletion() {
    let world = World::new();
    world.commit("a.txt", "a", TODAY);
    let left = world.left();
    assert_eq!(names(&left), listed(&[(Stands::OnlyHere, "main")]));
    assert_eq!(left.left[0].next, "git log --oneline main --not --remotes");
}

#[test]
fn the_tool_gives_the_same_list_and_says_so_when_nothing_is_left() {
    let world = World::new();
    let ToolFn::WithData(tool) = pulls::tool().call else {
        panic!("the tool needs no unit");
    };
    let answer = world
        .asked(|checkout| tool.call(checkout, &json!({"verb": "left"})))
        .unwrap();
    assert_eq!(
        answer.parts(),
        [AnswerPart::Own(String::from(
            "Nothing stopped halfway here."
        ))]
    );
}
