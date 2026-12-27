#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::path::{Path, PathBuf};

use lane::{
    Between, Clock, Cx, Error, Issues, Mode, OWNER_PR_PROBE, Outcome, PULL_REQUEST_MERGE_STEP,
    Programs, RemoteBranches, Repo, Settled, Stop,
};
use machines::unit::State;
use pull_requests::{EVERY, Lane, PASSED_TEST, add, effects, unit};
use support::crash_points::at_no_point_and_then_every_point_in;
use support::fake_gh::{FakeGh, fork_opens_from};
use support::{GREETING, Harness, SessionPlan, git, prompt_of, push_elsewhere, starts_of};
use tracker::{NewFence, Tracker, Unit, UnitId};

const CONTRIBUTOR: &str = "contributor";
const FORK: &str = "mine";
const ISSUE: u64 = 7;
const QUEUE: lane::IssueQueue = lane::IssueQueue {
    kind: "factory",
    label: "approved",
    repository: |_| Ok(String::from("o/r")),
    holds: None,
    prerequisites: None,
};

struct World {
    harness: Harness,
    gh: FakeGh,
    fork: PathBuf,
}

impl World {
    fn new() -> World {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let fork = harness.dir.path().join("fork.git");
        git(
            harness.dir.path(),
            &[
                "clone",
                "-q",
                "--bare",
                harness.origin.to_str().unwrap(),
                fork.to_str().unwrap(),
            ],
        );
        gh.takes_from_fork(CONTRIBUTOR, &fork);
        git(&harness.root, &["remote", "add", FORK, "to be set"]);
        for (remote, address, repository) in [
            ("origin", "https://github.com/o/r.git", &harness.origin),
            (FORK, "git@github.com:contributor/r.git", &fork),
        ] {
            let stands_for = format!("url.{}.insteadOf", repository.display());
            git(&harness.root, &["config", &stands_for, address]);
            git(&harness.root, &["remote", "set-url", remote, address]);
        }
        World { harness, gh, fork }
    }

    fn repo(&self) -> Repo {
        Repo {
            fork: Some(FORK.to_owned()),
            ..Repo::new(&self.harness.root)
        }
    }

    fn lane(&self) -> Lane<'_> {
        Lane::on(&self.harness, &self.gh, self.repo())
    }

    fn reader_setup<'a>(&'a self, store: &'a mut store::Store, gh: lane::Gh) -> lane::Setup<'a> {
        let mut setup = self.harness.setup(store, &self.harness.worker);
        setup.repo = self.repo();
        setup.settings.gh = gh;
        setup.settings.probes = self
            .lane()
            .probes
            .into_iter()
            .map(|probe| probe.name)
            .collect();
        setup
    }

    fn work(&self, clock: &dyn Clock) {
        self.lane()
            .work_with(Mode::UntilEmpty, clock, &|_| Between::NothingDue)
            .unwrap();
    }

    fn with_a(kind: &str) -> World {
        let world = World::new();
        add(&world.harness, kind);
        world.harness.plan(SessionPlan::done("hello, world"));
        world
    }

    fn branch(&self) -> String {
        self.harness.branch(1)
    }

    fn state(&self) -> State {
        unit(&self.harness, UnitId(1)).state
    }

    fn is_asked_for_changes(&self, number: u64) {
        let review = serde_json::json!([{
            "author": {"login": "maintainer"}, "body": "add notes", "state": "CHANGES_REQUESTED",
            "commit": {"oid": self.gh.head_of(number)},
        }]);
        std::fs::write(self.gh.pr(number).join("reviews"), review.to_string()).unwrap();
        self.harness.clock.advance(EVERY);
    }

    fn lands(&self, number: u64) {
        self.gh.owner_merges(number, "--squash");
        self.harness.clock.advance(EVERY);
        self.lane().work(Mode::UntilEmpty);
        assert_eq!(self.state(), State::Done);
    }
}

fn take_issue(
    world: &World,
    number: u64,
    gh: &lane::Gh,
) -> Result<(lane::Took, String), lane::TakeFailed> {
    lane::take_by_key_with_notice(
        &mut world.harness.store(),
        &[lane::LaneKind::issues("issues", QUEUE)],
        &lane::ByKey {
            key: &lane::issue_key("o/r", number),
            holder: "lane",
            ttl: EVERY,
            now: world.harness.clock.now(),
            max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
            repo: &world.repo(),
            git_limit: lane::DEFAULT_GIT_LIMIT,
            gh,
            held_by_level: &tracker::HeldByLevel::default(),
        },
        None,
    )
}

#[test]
fn a_reader_taking_an_unlabelled_report_by_key_is_told_how_to_get_it_approved() {
    let world = World::new();
    let fake = &world.gh;
    fake.viewer_has("READ");
    let record = serde_json::json!({"data": {
        "viewer": {"login": "keeper", "__typename": "User"},
        "repository": {"i61": {
            "number": 61, "title": "issue 61", "state": "OPEN",
            "author": {"login": "reporter", "__typename": "User"},
            "editor": null, "lastEditedAt": null, "labels": {"nodes": []},
            "blockedBy": {"totalCount": 0, "nodes": []}
        }}
    }});
    std::fs::write(fake.state.join("fresh"), record.to_string()).unwrap();
    let gh = lane::Gh {
        words_from: lane::WordsFrom::SignedInAccount,
        labels_from: lane::LabelsFrom::WhoMayApprove,
        ..pull_requests::gh_for(fake, &world.repo())
    };
    let why = take_issue(&world, 61, &gh).unwrap_err().to_string();
    assert!(
        why.contains("an account that may approve work must read the issue and apply approved"),
        "{why}"
    );
}

#[test]
fn a_reader_records_who_applied_the_label_without_needing_permission_to_check_their_role() {
    let maintainer = serde_json::json!({"login": "mai", "__typename": "User"});
    for (current_label, actor, expected) in [
        ("approved", maintainer.clone(), "mai"),
        ("approved", serde_json::Value::Null, "unknown"),
        ("other", maintainer, "keeper"),
    ] {
        let world = World::new();
        let fake = &world.gh;
        fake.viewer_has("READ");
        fake.refuses_permissions("gh: Resource not accessible (HTTP 403)\n");
        let record = serde_json::json!({"data": {"repository": {"i61": {
            "number": 61, "title": "issue 61", "state": "OPEN",
            "author": {"login": "reporter", "__typename": "User"},
            "labels": {"nodes": [{"name": current_label}]},
            "labelings": {
                "pageInfo": {"hasPreviousPage": false, "startCursor": null},
                "nodes": [{
                    "createdAt": "2026-02-03T04:05:06Z",
                    "actor": actor, "label": {"name": "approved"}
                }]
            },
            "blockedBy": {"totalCount": 0, "nodes": []}
        }}}});
        std::fs::write(fake.state.join("fresh"), record.to_string()).unwrap();
        let gh = lane::Gh {
            labels_from: lane::LabelsFrom::WhoMayApprove,
            ..pull_requests::gh_for(fake, &world.repo())
        };
        let (lane::Took::Claimed(claim), _) = take_issue(&world, 61, &gh).unwrap() else {
            panic!("a reader can take a labeled issue from a fork")
        };
        let people =
            tracker::issue_people_at(&world.harness.sql(), claim.unit.id, Some(claim.attempt))
                .unwrap()
                .unwrap();
        assert_eq!(people.asked_by, "reporter");
        assert_eq!(
            people.approved_by, expected,
            "use the last actor only while the approval label is present"
        );
        assert!(
            fake.calls()
                .iter()
                .any(|call| call.contains("LABELED_EVENT"))
        );
        assert_eq!(fake.called("api repos/o/r/collaborators/mai/permission"), 0);
    }
}

#[test]
fn a_reader_takes_an_unapproved_issue_locally_beside_open_pulls_then_publishes_only_from_the_fork()
{
    let world = World::new();
    let fake = &world.gh;
    fake.viewer_has("READ");
    let n = fake.issue_opened(
        "fix the greeting",
        "Make the greeting say hello, world.",
        &[],
    );
    let closes = format!("Closes o/r#{n}");
    let body = format!("{closes}\nstranger words");
    for (branch, checks) in [
        ("one", PASSED_TEST),
        ("two", r#"[{"context":"stranger words","state":"FAILURE"}]"#),
        ("three", r#"[{"state":"PENDING"}]"#),
    ] {
        let number = fork_opens_from(&fake.state, branch, &body, checks);
        std::fs::write(
            fake.pr(number).join("created"),
            world.harness.clock.now().to_string(),
        )
        .unwrap();
    }
    fork_opens_from(&fake.state, "other", "unrelated", "[]");
    world
        .harness
        .clock
        .advance(jiff::SignedDuration::from_hours(5));
    let gh = lane::Gh {
        labels_from: lane::LabelsFrom::WhoMayApprove,
        ..pull_requests::gh_for(fake, &world.repo())
    };
    let (took, notice) = take_issue(&world, n, &gh).unwrap();
    let lane::Took::Claimed(claim) = took else {
        panic!("take the issue despite the other pull requests")
    };
    assert!(
        tracker::fence_of(&world.harness.sql(), claim.unit.id)
            .unwrap()
            .is_none()
    );
    let people = tracker::issue_people_at(&world.harness.sql(), claim.unit.id, Some(claim.attempt))
        .unwrap()
        .unwrap();
    assert_eq!(
        people.approved_by, "keeper",
        "the signed-in reader took the unlabeled issue"
    );
    assert!(
        claim.unit.labels.is_empty(),
        "a reader cannot approve the issue"
    );
    for (number, checks) in [(1, "passed"), (2, "failed"), (3, "pending")] {
        assert!(
            notice
                .lines()
                .any(|line| line.contains(&format!("pull request #{number} "))
                    && line.contains("5 hours ago")
                    && line.contains(&format!("checks {checks}"))),
            "{notice}"
        );
    }
    assert!(
        !notice.contains("stranger") && !notice.contains("#4"),
        "{notice}"
    );
    assert_eq!(branches_in(&world.harness.origin), ["main"]);
    assert_eq!(branches_in(&world.fork), ["main"]);
    for call in fake.calls() {
        assert!(
            call.starts_with("api graphql ")
                || call.starts_with("issue view ")
                || call.starts_with("pr view "),
            "{call}"
        );
        if call.contains("LABELED_EVENT") {
            assert!(
                call.contains("query IssueRecords"),
                "read label history only with the fresh issue when the label is absent: {call}"
            );
        }
        if call.starts_with("pr view ") {
            assert!(
                call.ends_with("--json number,state,createdAt,statusCheckRollup"),
                "{call}"
            );
        }
    }
    world.harness.plan(SessionPlan::done("hello, world"));
    let mut store = world.harness.store();
    let mut setup = world.reader_setup(&mut store, gh);
    let programs = Programs::new().with(QUEUE.kind, pull_requests::factory_merges);
    let settled = lane::work_one(&mut setup, &programs, &claim);
    assert!(
        matches!(settled.ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(branches_in(&world.harness.origin), ["main"]);
    assert_eq!(branches_in(&world.fork), ["main", &world.branch()]);
    assert_eq!(fake.called("pr create"), 1);
    assert_eq!(fake.pr_file(5, "head_owner"), CONTRIBUTOR);
    assert!(!fake.is_draft(5));
    assert!(fake.pr_file(5, "body").contains(&closes));
    assert_eq!(fake.called("pr merge"), 0);
}

#[test]
fn a_readers_issue_can_be_taken_again_by_key_and_from_the_queue_after_assignment() {
    let world = World::new();
    let fake = &world.gh;
    fake.viewer_has("READ");
    let n = fake.issue_opened("fix the greeting", "Say hello, world.", &[QUEUE.label]);
    let gh = lane::Gh {
        respect_assignees: true,
        ..pull_requests::gh_for(fake, &world.repo())
    };
    let take = || {
        let (lane::Took::Claimed(claim), _) = take_issue(&world, n, &gh).unwrap() else {
            panic!("let the reader take the issue by key")
        };
        claim
    };
    let first = take();
    let harness = &world.harness;
    let mut issue = fake.issue(n);
    issue["assignees"] = serde_json::json!([{"login": "colleague"}]);
    std::fs::write(fake.holds_issues().join(n.to_string()), issue.to_string()).unwrap();
    let release = |claim: &tracker::Claim| {
        assert!(
            tracker::fence_of(&harness.sql(), claim.unit.id)
                .unwrap()
                .is_none()
        );
        let unit = Tracker::new(&mut harness.store())
            .release(claim.unit.id, claim.attempt, "retry", harness.clock.now())
            .unwrap();
        assert_eq!(unit.state, State::Queued);
    };
    release(&first);
    let issues = Issues::new(&gh, &harness.root, "o/r");
    let listing = QUEUE
        .listing(&issues, &harness.store(), harness.clock.now())
        .unwrap();
    assert!(listing.open.iter().any(|issue| issue.number == n));
    assert!(
        !listing.assigned_elsewhere.contains_key(&n),
        "keep a reader's retry in the listing"
    );
    let retry = take();
    assert_eq!(retry.unit.id, first.unit.id);

    let mut store = harness.store();
    let mut setup = world.reader_setup(&mut store, gh);
    let programs = Programs::new().with(QUEUE.kind, pull_requests::factory_merges);
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane::work_one(&mut setup, &programs, &retry);
    assert!(
        matches!(settled.ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    world.is_asked_for_changes(1);
    world.lane().ask_github();
    let tracker::Resume::Resumed(resumed) = Tracker::new(setup.store)
        .resume("lane", EVERY, harness.clock.now())
        .unwrap()
    else {
        panic!("resume the reader's pull request for the requested changes")
    };
    release(&resumed);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    let settled = lane::work(&mut setup, &programs, Mode::Once).unwrap();
    assert_eq!(
        settled.len(),
        1,
        "take the reader's queued repair: {settled:?}"
    );
    assert_eq!(settled[0].unit, first.unit.id);
    assert_eq!(world.state(), State::Waiting, "{settled:?}");
    assert_eq!(fake.called("pr create"), 1);
    let notes = format!("{}:notes.txt", fake.head_of(1));
    assert_eq!(git(&world.fork, &["show", &notes]), "fixed");
}

#[test]
fn unknown_permission_and_untrusted_text_each_refuse_before_creating_a_unit() {
    let world = World::new();
    let fake = &world.gh;
    let n = 8;
    let fresh = serde_json::json!({"data":{
        "viewer":{"login":"keeper","__typename":"User"},
        "repository":{"i8":{
            "number":n,"state":"OPEN","title":"issue","body":"words",
            "author":{"login":"other","__typename":"User"},"editor":null,"lastEditedAt":null,
            "labels":{"nodes":[]},"blockedBy":{"totalCount":0,"nodes":[]}
        }}
    }});
    std::fs::write(fake.state.join("fresh"), fresh.to_string()).unwrap();
    let gh = pull_requests::gh_for(fake, &world.repo());
    fake.viewer_has("UNKNOWN");
    let refused = take_issue(&world, n, &gh).unwrap_err().to_string();
    assert!(
        refused.contains("permission") && refused.contains("o/r"),
        "{refused}"
    );
    fake.viewer_has("TRIAGE");
    let gh = lane::Gh {
        words_from: lane::WordsFrom::SignedInAccount,
        ..gh
    };
    let refused = take_issue(&world, n, &gh).unwrap_err().to_string();
    assert!(refused.contains("another account"), "{refused}");
    assert!(
        Tracker::new(&mut world.harness.store())
            .list(None)
            .unwrap()
            .is_empty()
    );
    assert_eq!(fake.called("pr create"), 0);
}

fn branches_in(repository: &Path) -> Vec<String> {
    let format = "--format=%(refname:short)";
    git(repository, &["for-each-ref", format, "refs/heads"])
        .lines()
        .map(str::to_owned)
        .collect()
}

fn holds(repository: &Path, commit: &str, tip: &str) -> bool {
    git(repository, &["rev-list", tip])
        .lines()
        .any(|held| held == commit)
}

#[test]
fn the_branch_is_only_on_the_fork_the_pull_request_on_the_project_and_a_fix_goes_to_the_same_one() {
    let world = World::with_a("factory");
    world.lane().work(Mode::UntilEmpty);
    let branch = world.branch();
    let on_the_fork_alone = || {
        assert_eq!(branches_in(&world.harness.origin), ["main"]);
        assert_eq!(branches_in(&world.fork), ["main", &branch]);
        assert_eq!(world.gh.pull_requests(), [1]);
    };
    on_the_fork_alone();
    let head = format!("pr create --head {CONTRIBUTOR}:{branch} --base main ");
    assert_eq!(world.gh.called(&head), 1, "{:?}", world.gh.calls());

    let opened_at = world.gh.head_of(1);
    world.is_asked_for_changes(1);
    world
        .harness
        .plan(SessionPlan::writes("notes.txt", "fixed"));
    world.lane().work(Mode::UntilEmpty);
    let sessions = starts_of(&world.harness, "claude");
    assert!(prompt_of(&sessions[1]).contains("maintainer: add notes"));
    on_the_fork_alone();
    let fixed = world.gh.head_of(1);
    assert!(fixed != opened_at && holds(&world.fork, &opened_at, &fixed));
    assert_eq!(world.gh.called("pr create"), 1);

    world.gh.checks_on_head(1, PASSED_TEST);
    world.harness.clock.advance(EVERY);
    world.lane().work(Mode::UntilEmpty);
    assert_eq!(world.state(), State::Waiting);
    assert_eq!(world.gh.called("pr merge"), 0, "wf merges nothing here");
    assert_eq!(effects(&world.harness, PULL_REQUEST_MERGE_STEP), 0);
    let waits_on: String = world
        .harness
        .sql()
        .query_row(
            "SELECT input FROM effect WHERE kind = 'wait' ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(waits_on.contains(OWNER_PR_PROBE), "{waits_on}");
    world.lands(1);
}

#[test]
fn a_crash_around_the_opening_finds_the_pull_request_again_and_opens_no_second() {
    let killed_after_it_was_opened = at_no_point_and_then_every_point_in(
        &["pull_request 1"],
        || World::with_a("owner"),
        World::work,
        |world, at| {
            let opened = world.gh.pull_requests() == [1];
            let recorded: bool = world
                .harness
                .sql()
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM effect WHERE kind = 'pull_request' AND result IS NOT NULL)",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            world.work(&*world.harness.clock);
            assert_eq!(world.gh.pull_requests(), [1], "killed at clock call {at:?}");
            assert_eq!(world.state(), State::Waiting, "killed at {at:?}");
            assert_eq!(branches_in(&world.harness.origin), ["main"]);
            opened && !recorded
        },
    );
    assert!(killed_after_it_was_opened.contains(&true));
}

#[test]
fn a_strangers_pull_request_from_a_branch_of_the_same_name_is_not_the_units_own() {
    let world = World::with_a("owner");
    let branch = world.harness.store_branch(1);
    let strangers = fork_opens_from(&world.gh.state, &branch, "", "[]");
    std::fs::write(world.gh.pr(strangers).join("head_owner"), "stranger").unwrap();
    world.lane().work(Mode::UntilEmpty);
    assert_eq!(world.gh.on_branch(&branch), [strangers, 2]);
    assert_eq!(world.gh.pr_file(2, "head_owner"), CONTRIBUTOR);

    world.is_asked_for_changes(2);
    world
        .harness
        .plan(SessionPlan::writes("notes.txt", "fixed"));
    world.lane().work(Mode::UntilEmpty);
    assert_eq!(world.gh.called("pr create"), 1);
    assert_eq!(world.gh.pr_file(strangers, "body"), "");
    world.lands(2);
}

#[test]
fn a_moved_base_is_merged_in_from_the_project_while_the_forks_is_far_behind() {
    let world = World::with_a("owner");
    let project = &world.harness.origin;
    push_elsewhere(project, "before.txt", "landed before the unit began");
    let forks_main = git(&world.fork, &["rev-parse", "main"]);
    world.lane().work(Mode::UntilEmpty);
    push_elsewhere(project, GREETING, "hi");
    let moved = git(project, &["rev-parse", "main"]);
    world.harness.plan(SessionPlan::done("hello, world"));
    world.harness.clock.advance(EVERY);
    world.lane().work(Mode::UntilEmpty);
    let head = world.gh.head_of(1);
    assert!(holds(&world.fork, &moved, &head), "{head} lacks {moved}");
    assert_eq!(git(&world.fork, &["rev-parse", "main"]), forks_main);
    assert_eq!(git(project, &["rev-parse", "main"]), moved);
    world.lands(1);
}

#[test]
fn with_one_remote_each_gh_call_is_as_it_was_and_names_no_repository() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let seen = harness.dir.path().join("gh-repo");
    gh.hook_before(
        "pr-create",
        &format!("echo \"${{GH_REPO-unset}}\" > '{}'", seen.display()),
    );
    add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    Lane::new(&harness, &gh).work(Mode::UntilEmpty);
    let branch = harness.branch(1);
    let list = format!(
        "pr list --head {branch} --state open --limit 100 --json number,url,isDraft,isCrossRepository"
    );
    let calls = gh.calls();
    let opening: Vec<&str> = calls.iter().take(3).map(String::as_str).collect();
    assert_eq!(opening[0], list);
    assert!(
        opening[1].starts_with(&format!("pr create --head {branch} --base main --title ")),
        "{opening:?}"
    );
    assert_eq!(calls.iter().filter(|call| **call == list).count(), 2);
    assert_eq!(std::fs::read_to_string(seen).unwrap(), "unset\n");
}

#[test]
fn a_landing_that_would_push_to_the_project_is_refused_and_a_fork_of_the_same_account_too() {
    fn lands_by_itself(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
        let (workspace, checked) = support::fix_and_gate(cx, unit)?.unwrap();
        cx.land(&workspace, checked, &[])?.unwrap();
        unreachable!("a landing past the refusal")
    }
    let world = World::with_a("owner");
    let mut lane = world.lane();
    lane.owner_program = lands_by_itself;
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(&settled[0].ended, Err(Stop::Broken(Error::LandsOnlyByPullRequest { fork })) if fork == FORK),
        "{settled:?}"
    );
    assert_eq!(world.state(), State::Stuck);

    assert!(world.repo().fork_can_be_named().is_ok());
    let of_the_project = "https://github.com/O/another.git";
    let root = &world.harness.root;
    git(root, &["remote", "set-url", FORK, of_the_project]);
    assert!(matches!(
        world.repo().fork_can_be_named(),
        Err(Error::ForkOfItsOwnAccount { .. })
    ));
    git(root, &["remote", "set-url", FORK, "../fork.git"]);
    let unnamed = world.repo().fork_can_be_named().unwrap_err().to_string();
    assert!(unnamed.contains("the remote mine names no GitHub repository"));
}

fn works(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    cx.workspace()?;
    Ok(Outcome::finished("worked"))
}

fn works_the_claimed(world: &World) -> Vec<Settled> {
    let mut store = world.harness.store();
    let mut setup = world.harness.setup(&mut store, &world.harness.worker);
    setup.repo = world.repo();
    setup.settings.gh = pull_requests::gh_for(&world.gh, &setup.repo);
    lane::work(
        &mut setup,
        &Programs::new().with("issue", works),
        Mode::Once,
    )
    .unwrap()
}

fn claims_the_issue(world: &World) -> (String, String) {
    let harness = &world.harness;
    let key = lane::issue_key("o/r", ISSUE);
    let message = format!("Take it\n\n{}: {key}", lane::CLAIM_TRAILER);
    let main = "origin/main";
    let tree = format!("{main}^{{tree}}");
    let claim = git(
        &harness.root,
        &["commit-tree", &tree, "-p", main, "-m", &message],
    );
    let issue = lane::Issue {
        number: ISSUE,
        title: String::from("an issue"),
        body: String::new(),
        state: String::from("OPEN"),
        url: format!("https://github.test/o/r/issues/{ISSUE}"),
        labels: Vec::new(),
        assignees: Vec::new(),
    };
    let gh = world.gh.gh();
    let outside = Issues::new(&gh, &harness.root, "o/r").outside(&issue, "issue");
    let fence = NewFence {
        repo: String::from("o/r"),
        issue: ISSUE,
        claim: claim.clone(),
    };
    Tracker::new(&mut harness.store())
        .claim_outside_fenced("lane", EVERY, harness.clock.now(), &outside, &fence)
        .unwrap()
        .unwrap();
    (tracker::branch_from_key(&key), claim)
}

fn opens_what_closes_the_issue(world: &World, remote: &str, head: &str, pushed: &str) {
    git(&world.harness.root, &["push", "-q", remote, pushed]);
    let closes = format!("Closes o/r#{ISSUE}");
    world.gh.run(&[
        "pr", "create", "--draft", "--head", head, "--title", "an issue", "--body", &closes,
    ]);
}

#[test]
fn a_claimed_issues_draft_comes_from_the_fork_and_is_found_again_after_a_crash() {
    for crashed_after_opening in [false, true] {
        let world = World::new();
        world.gh.viewer_has("READ");
        let (branch, claim) = claims_the_issue(&world);
        if crashed_after_opening {
            let head = format!("{CONTRIBUTOR}:{branch}");
            let pushed = format!("{claim}:refs/heads/{branch}");
            opens_what_closes_the_issue(&world, FORK, &head, &pushed);
        }
        let settled = works_the_claimed(&world);
        assert!(
            matches!(settled[0].ended, Ok(Outcome::Finished { .. })),
            "the unit's own draft is not another holder's: {settled:?}"
        );
        assert_eq!(world.gh.pull_requests(), [1]);
        assert_eq!(world.gh.pr_file(1, "head_owner"), CONTRIBUTOR);
        assert!(
            tracker::pull_requests_beside_claim(&world.harness.sql(), UnitId(1))
                .unwrap()
                .is_empty(),
            "keep the recovered draft out of the pull requests beside its own claim"
        );
        assert_eq!(branches_in(&world.harness.origin), ["main"]);
        assert_eq!(git(&world.fork, &["rev-parse", &branch]), claim);
    }
}

#[test]
fn a_second_factory_on_the_same_fork_can_ask_the_holder_of_a_silent_draft() {
    let world = World::new();
    let (branch, claim) = claims_the_issue(&world);
    let head = format!("{CONTRIBUTOR}:{branch}");
    let pushed = format!("{claim}:refs/heads/{branch}");
    opens_what_closes_the_issue(&world, FORK, &head, &pushed);
    world.gh.gives_role(CONTRIBUTOR, "read", "read");
    std::fs::write(world.gh.pr(1).join("author"), CONTRIBUTOR).unwrap();

    let second = Harness::new();
    let repo = world.repo();
    let drafts = lane::Drafts {
        gh: pull_requests::gh_for(&world.gh, &repo),
        repo,
        git_limit: lane::DEFAULT_GIT_LIMIT,
    };
    let key = lane::issue_key("o/r", ISSUE);
    let now = support::long_ago_and_far_ahead()[1];
    let ask = |at| lane::ask_holder(&second.store(), &drafts, &key, at).unwrap();
    let asked = ask(now);
    assert!(asked.now_asked);
    assert_eq!(asked.holder.as_deref(), Some(CONTRIBUTOR));
    assert!(ask(now + lane::ANSWER_WITHIN).can_be_taken);
}

#[test]
fn a_pull_request_from_the_projects_branch_of_the_same_name_holds_the_issue_for_another() {
    let world = World::new();
    let (branch, _) = claims_the_issue(&world);
    let pushed = format!("origin/main:refs/heads/{branch}");
    opens_what_closes_the_issue(&world, "origin", &branch, &pushed);
    let settled = works_the_claimed(&world);
    assert_eq!(settled[0].outcome_name(), "fence_lost", "{settled:?}");
    let said = format!("{:?}", settled[0].settle);
    assert!(said.contains(&format!("ago from {branch}")), "{said}");
    assert_eq!(branches_in(&world.fork), ["main"]);
}

#[test]
fn a_landed_units_branch_is_deleted_from_the_fork_once_its_pull_request_is_closed() {
    let world = World::with_a("owner");
    world.lane().work(Mode::UntilEmpty);
    world.lands(1);
    let repo = world.repo();
    let gh = pull_requests::gh_for(&world.gh, &repo);
    let branches = RemoteBranches {
        gh: &gh,
        repo: &repo,
        git_limit: lane::DEFAULT_GIT_LIMIT,
    };
    let kept = |state: &str| {
        std::fs::write(world.gh.pr(1).join("state"), state).unwrap();
        branches.leftovers(&world.harness.store()).unwrap()
    };
    let open = kept("OPEN");
    assert_eq!(
        open.of_done_units[0].kept,
        Some(lane::BranchKept::HeadOfPullRequest(1))
    );
    let ended = branches.delete(kept("MERGED").of_done_units);
    assert_eq!(ended.deleted.len(), 1, "{ended:?}");
    assert_eq!(branches_in(&world.fork), ["main"]);
}
