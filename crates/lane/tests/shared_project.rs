#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{
    ByKey, Clock, Cx, Drafts, Gh, LabelsFrom, LaneKind, Mode, Outcome, Programs, Repo, Settled,
    Stop, Took,
};
use machines::unit::State;
use pull_requests::{EVERY, PASSED_TEST, factory_merges};
use serde_json::Value;
use support::{Harness, SessionPlan, git};
use test_github::FakeGh;
use tracker::{Claim, On, Probes, Tracker, Unit};

const PROJECT: &str = "o/r";
const CONTRIBUTOR: &str = "contributor";
const HELPER: &str = "helper";
const STRANGER: &str = "stranger";
const READY: &str = "ready";
const ISSUE: u64 = 101;
const OTHER: u64 = 102;
const OUTSIDE: u64 = 1;
const CHANGE: u64 = 2;
const CONTRIBUTION: u64 = 3;

fn queue() -> LaneKind {
    LaneKind::issues(
        "issues",
        lane::IssueQueue {
            repository: |_| Ok(PROJECT.to_owned()),
            label: READY,
            kind: "issue",
            holds: None,
            prerequisites: None,
        },
    )
}

fn goes_silent(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    cx.wait_for_all([On::Time(Timestamp::MAX)])?;
    panic!("the first factory must lose its fence before resuming")
}

fn fork(fake: &FakeGh, login: &str) -> PathBuf {
    let dir = fake.state.join(format!("{login}.git"));
    git(
        &fake.state,
        &[
            "clone",
            "-q",
            "--bare",
            fake.origin.to_str().unwrap(),
            dir.to_str().unwrap(),
        ],
    );
    fake.takes_from_fork(login, &dir);
    dir
}

struct Factory {
    login: &'static str,
    harness: Harness,
    repo: Repo,
    gh: Gh,
}

impl Factory {
    fn new(fake: &FakeGh, login: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        git(
            dir.path(),
            &["clone", "-q", fake.origin.to_str().unwrap(), "work"],
        );
        let root = dir.path().join("work");
        let mut repo = Repo::new(&root);
        let remote = |name: &str, owner: &str, local: &Path| {
            let url = format!("https://github.com/{owner}/r.git");
            git(
                &root,
                &[
                    "config",
                    &format!("url.{}.insteadOf", local.display()),
                    &url,
                ],
            );
            git(&root, &["remote", "set-url", name, &url]);
        };
        remote("origin", "o", &fake.origin);
        if login == CONTRIBUTOR {
            git(&root, &["remote", "add", "mine", "placeholder"]);
            remote("mine", login, &fork(fake, login));
            repo.fork = Some("mine".into());
        }
        let harness = Harness::with_repositories(dir, fake.origin.clone(), root);
        let gh = Gh {
            project: Some(repo.remote.clone()),
            factory: Some(login.to_owned()),
            labels_from: LabelsFrom::WhoMayApprove,
            ..fake.signed_in_as(login).gh()
        };
        Self {
            login,
            harness,
            repo,
            gh,
        }
    }

    fn take(&self, number: u64) -> Result<Claim, String> {
        let took = lane::take_by_key(
            &mut self.harness.store(),
            &[queue()],
            &ByKey {
                key: &lane::issue_key(PROJECT, number),
                holder: self.login,
                ttl: support::TTL,
                now: self.harness.clock.now(),
                max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
                repo: &self.repo,
                git_limit: lane::DEFAULT_GIT_LIMIT,
                gh: &self.gh,
                held_by_level: &tracker::HeldByLevel::default(),
            },
        )
        .map_err(|e| e.to_string())?;
        match took {
            Took::Claimed(claim) => Ok(*claim),
            Took::Nothing(wait) => Err(format!("{wait:?}")),
        }
    }

    fn work(&self, claim: Option<&Claim>, program: lane::Program) -> Vec<Settled> {
        let mut store = self.harness.store();
        let mut setup = self.harness.setup(&mut store, &self.harness.worker);
        let probes = lane::pull_request_probes(&self.gh, &self.repo, EVERY);
        let run = |store: &mut store::Store| {
            support::ask_probes(store, &probes, &|| self.harness.clock.now())
        };
        setup.repo = self.repo.clone();
        setup.settings.gh = self.gh.clone();
        setup.settings.probes = probes.iter().map(|probe| probe.name.clone()).collect();
        setup.settings.poll = EVERY;
        setup.between_polls = Some(&run);
        setup.kind = Some(queue());
        let programs = Programs::new().with("issue", program);
        match claim {
            Some(claim) => vec![lane::work_one(&mut setup, &programs, claim)],
            None => lane::work(&mut setup, &programs, Mode::Once).unwrap(),
        }
    }

    fn publish(&self, claim: &Claim) {
        let mut plan = SessionPlan::done("hello, world");
        if self.login == CONTRIBUTOR {
            plan.writes
                .push(("notes.txt".into(), "from the fork".into()));
        }
        self.harness.plan(plan);
        let settled = self.work(Some(claim), factory_merges);
        assert!(
            matches!(settled[0].ended, Err(Stop::Suspended { .. })),
            "{settled:?}"
        );
    }

    fn poll(&self) {
        let probes = lane::pull_request_probes(&self.gh, &self.repo, EVERY);
        Probes::new(&mut self.harness.store())
            .run_due(&probes, &|| self.harness.clock.now())
            .unwrap();
    }

    fn check_wait(&self, unit: &Unit, gh: &FakeGh, number: u64, probe: &str) {
        assert_eq!(gh.pr_file(number, "state"), "OPEN");
        assert!(!gh.is_draft(number));
        let waiting = tracker::wait_of(&self.harness.sql(), unit.id, self.harness.clock.now())
            .unwrap()
            .unwrap();
        let On::Probe { name, arg } = &waiting.things[0].on else {
            panic!("wait for pull request #{number}: {waiting:?}");
        };
        assert_eq!(name, probe);
        assert_eq!(
            lane::parse_pr_arg(arg).unwrap(),
            (number, gh.head_of(number).as_str())
        );
    }

    fn units(&self) -> Vec<Unit> {
        Tracker::new(&mut self.harness.store()).list(None).unwrap()
    }
}

struct Project {
    fake: FakeGh,
    first: Factory,
    next: Factory,
    contributor: Factory,
    base: String,
}

fn refuses(fake: &FakeGh, login: &str, args: &[&str]) {
    let ran = std::process::Command::new(fake.signed_in_as(login).program)
        .env("GH_REPO", "github.com/o/r")
        .args(args)
        .output()
        .unwrap();
    assert!(
        !ran.status.success() && String::from_utf8_lossy(&ran.stderr).contains("HTTP 403"),
        "the fake must refuse {login}'s {args:?} with 403: {ran:?}"
    );
}

fn check_permissions() {
    let harness = Harness::new();
    let fake = &FakeGh::new(&harness);
    fake.gives_role(HELPER, "triage", "triage");
    fake.gives_role(CONTRIBUTOR, "read", "read");
    fake.gives_role(STRANGER, "read", "read");
    fake.issue_opened("an issue", "", &[]);
    refuses(fake, HELPER, &["pr", "merge", "1", "--squash"]);
    refuses(
        fake,
        CONTRIBUTOR,
        &["issue", "edit", &ISSUE.to_string(), "--add-label", READY],
    );
    refuses(
        fake,
        CONTRIBUTOR,
        &["api", "repos/o/r/collaborators/helper/permission"],
    );
    refuses(fake, STRANGER, &["pr", "create", "--head", "main"]);
    let log = fake.state.join("known/forbidden");
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 4);
}

impl Project {
    fn new(harness: &Harness, first: &'static str, next: &'static str) -> Self {
        let fake = FakeGh::new(harness);
        for (login, role) in [
            (first, "maintain"),
            (next, "maintain"),
            (HELPER, "triage"),
            (CONTRIBUTOR, "read"),
            (STRANGER, "read"),
        ] {
            fake.gives_role(login, role, role);
        }
        fake.holds_issues();
        let reporter = fake.signed_in_as(CONTRIBUTOR);
        for title in ["fix the greeting", "add greeting notes"] {
            reporter.run(&["issue", "create", "--title", title, "--body", title]);
        }
        Self {
            first: Factory::new(&fake, first),
            next: Factory::new(&fake, next),
            contributor: Factory::new(&fake, CONTRIBUTOR),
            base: git(&fake.origin, &["rev-parse", "main"]),
            fake,
        }
    }

    fn factories(&self) -> [&Factory; 3] {
        [&self.first, &self.next, &self.contributor]
    }

    fn advance(&self, by: SignedDuration) {
        self.fake.clock.advance(by);
        self.fake.now(self.fake.clock.now());
        for factory in self.factories() {
            factory.harness.clock.advance(by);
        }
    }

    fn stranger_opens(&self) {
        let repo = fork(&self.fake, STRANGER);
        support::push_elsewhere(&repo, "untrusted", "outside");
        self.fake.signed_in_as(STRANGER).run(&[
            "pr",
            "create",
            "--head",
            "stranger:main",
            "--base",
            "main",
            "--body",
            &format!("Closes {PROJECT}#{ISSUE}"),
            "--title",
            "another fix",
        ]);
    }

    fn writes(&self, login: &str) -> bool {
        let account = self.fake.state.join("accounts").join(login);
        let role: Value = serde_json::from_slice(&std::fs::read(account).unwrap()).unwrap();
        role["user"]["permissions"]["push"].as_bool().unwrap()
    }

    fn check_pulls(&self, expected: [Option<State>; 3]) {
        let gh = &self.fake;
        let mut pulls = Vec::new();
        if !gh.pull_requests().is_empty() {
            pulls.push(OUTSIDE);
            assert_eq!(gh.pr_file(OUTSIDE, "state"), "OPEN");
            assert_eq!(gh.pr_file(OUTSIDE, "author"), STRANGER);
            assert_eq!(
                gh.pr_file(OUTSIDE, "body"),
                format!("Closes {PROJECT}#{ISSUE}")
            );
        }
        if expected[0].is_some() {
            pulls.push(CHANGE);
        }
        if expected[2] == Some(State::Waiting) {
            pulls.push(CONTRIBUTION);
        }
        assert_eq!(gh.pull_requests(), pulls);
        for issue in [ISSUE, OTHER] {
            let closes = format!("Closes {PROJECT}#{issue}");
            let writers: Vec<_> = pulls
                .iter()
                .copied()
                .filter(|&number| {
                    gh.pr_file(number, "state") == "OPEN"
                        && gh
                            .pr_file(number, "body")
                            .lines()
                            .any(|line| line == closes)
                        && self.writes(&gh.pr_file(number, "author"))
                })
                .collect();
            let held = issue == ISSUE && expected[0].is_some() && expected[1] != Some(State::Done);
            assert_eq!(
                writers,
                held.then_some(CHANGE).as_slice(),
                "writers holding #{issue}"
            );
        }
        let branches = git(
            &gh.origin,
            &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads"],
        );
        for branch in branches.lines().filter(|branch| *branch != "main") {
            assert!(expected[0].is_some());
            assert_eq!(
                branch,
                gh.branch_of(CHANGE),
                "only the maintainer claim belongs upstream"
            );
        }
    }

    fn check_unit(&self, factory: &Factory, unit: &Unit, taken_over: bool) {
        let gh = &self.fake;
        let sql = factory.harness.sql();
        let fence = tracker::fence_of(&sql, unit.id).unwrap();
        let pull = tracker::last_pull_request(&sql, unit.id)
            .unwrap()
            .map(|pr| pr.number);
        let people = tracker::issue_people_at(&sql, unit.id, Some(unit.attempt))
            .unwrap()
            .unwrap();
        assert_eq!(people.asked_by, CONTRIBUTOR);
        if factory.login == CONTRIBUTOR {
            assert_eq!(unit.key, Some(lane::issue_key(PROJECT, OTHER)));
            assert!(fence.is_none());
            assert_eq!(people.approved_by, CONTRIBUTOR);
            if unit.state == State::Claimed {
                assert!(pull.is_none());
                return;
            }
            assert_eq!(pull, Some(CONTRIBUTION));
            assert_eq!(
                gh.branch_of(CONTRIBUTION),
                factory.harness.branch(unit.id.0)
            );
            assert_eq!(gh.pr_file(CONTRIBUTION, "head_owner"), CONTRIBUTOR);
            assert_eq!(gh.pr_file(CONTRIBUTION, "author"), CONTRIBUTOR);
            assert!(
                gh.pr_file(CONTRIBUTION, "body")
                    .contains(&format!("Closes {PROJECT}#{OTHER}"))
            );
            factory.check_wait(unit, gh, CONTRIBUTION, lane::OWNER_PR_PROBE);
            return;
        }
        assert_eq!(unit.key, Some(lane::issue_key(PROJECT, ISSUE)));
        let issue = gh.issue(ISSUE);
        let approved = issue["labelings"]["nodes"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(approved["label"]["name"], READY);
        assert_eq!(approved["actor"]["login"], people.approved_by);
        assert!(self.writes(&people.approved_by));
        let fence = fence.unwrap();
        assert_eq!(fence.issue, ISSUE);
        assert_eq!(fence.repo, PROJECT);
        assert_eq!(pull, Some(CHANGE));
        assert_eq!(gh.branch_of(CHANGE), fence.branch);
        assert_eq!(gh.pr_file(CHANGE, "author"), self.first.login);
        if taken_over && factory.login == self.first.login {
            let successor = self.next.units().pop().unwrap();
            let current = tracker::fence_of(&self.next.harness.sql(), successor.id)
                .unwrap()
                .unwrap();
            assert_eq!(
                fence.claim,
                git(&gh.origin, &["rev-parse", &format!("{}^", current.claim)])
            );
            return;
        }
        if unit.state == State::Done {
            assert_eq!(
                tracker::landed_commit(&sql, unit.id).unwrap(),
                Some(gh.merge_commit(CHANGE))
            );
            return;
        }
        let head = gh.head_of(CHANGE);
        let latest = git(
            &gh.origin,
            &[
                "log",
                "-1",
                "--format=%H",
                &format!(
                    "--grep={}: {}",
                    lane::CLAIM_TRAILER,
                    lane::issue_key(PROJECT, ISSUE)
                ),
                &head,
            ],
        );
        assert_eq!(latest, fence.claim);
        if factory.login == self.next.login && unit.state == State::Waiting {
            factory.check_wait(unit, gh, CHANGE, lane::PR_PROBE);
        } else {
            assert!(gh.is_draft(CHANGE));
            assert_eq!(head, fence.claim);
            assert!(
                gh.pr_file(CHANGE, "body")
                    .contains(&format!("Held by: {}", factory.login))
            );
        }
    }

    fn check(&self, expected: [Option<State>; 3]) {
        let gh = &self.fake;
        let forbidden = gh.state.join("known/forbidden");
        assert!(
            !forbidden.exists(),
            "{}",
            std::fs::read_to_string(forbidden).unwrap()
        );
        self.check_pulls(expected);
        for (factory, state) in self.factories().into_iter().zip(expected) {
            let units = factory.units();
            assert_eq!(
                units.iter().map(|u| u.state).collect::<Vec<_>>(),
                state.as_slice(),
                "{}: {units:?}",
                factory.login
            );
            for unit in units {
                self.check_unit(factory, &unit, expected[1].is_some());
            }
        }
        assert_eq!(gh.issue(OTHER)["state"], "OPEN");
        let landed = expected[1] == Some(State::Done);
        assert_eq!(
            gh.issue(ISSUE)["state"],
            if landed { "CLOSED" } else { "OPEN" }
        );
        let main = git(&gh.origin, &["rev-parse", "main"]);
        if landed {
            assert_eq!(main, gh.merge_commit(CHANGE));
        } else {
            assert_eq!(main, self.base);
        }
    }
}

#[derive(Debug, PartialEq)]
struct End {
    project_tree: String,
    fork_tree: String,
    states: [State; 3],
    pulls: Vec<(String, bool)>,
}

fn rehearse(first: &'static str, next: &'static str) -> End {
    use State::{Claimed, Done, Dropped, Waiting};
    let harness = Harness::new();
    let project = Project::new(&harness, first, next);
    let gh = &project.fake;
    let silent = &project.first;
    let successor = &project.next;
    let contributor = &project.contributor;

    gh.signed_in_as(HELPER)
        .run(&["issue", "edit", &ISSUE.to_string(), "--add-label", READY]);
    project.check([None; 3]);
    for factory in [silent, successor] {
        assert!(factory.work(None, goes_silent).is_empty());
        project.check([None; 3]);
        assert!(support::starts_of(&factory.harness, "claude").is_empty());
    }
    assert!(gh.called("api repos/o/r/collaborators/helper/permission") >= 2);
    assert!(gh.pull_requests().is_empty());

    project.advance(EVERY);
    gh.signed_in_as(first)
        .run(&["issue", "edit", &ISSUE.to_string(), "--remove-label", READY]);
    gh.signed_in_as(first)
        .run(&["issue", "edit", &ISSUE.to_string(), "--add-label", READY]);
    project.check([None; 3]);
    project.stranger_opens();
    project.check([None; 3]);
    assert_eq!(gh.pull_requests(), [OUTSIDE]);
    let took = silent.work(None, goes_silent);
    assert_eq!(took.len(), 1, "{took:?} {:?}", gh.calls());
    let held = [Some(Waiting), None, None];
    project.check(held);
    let beside = tracker::pull_requests_beside_claim(&silent.harness.sql(), took[0].unit).unwrap();
    assert_eq!(
        beside.iter().map(|pr| pr.number).collect::<Vec<_>>(),
        [OUTSIDE]
    );
    let refused = successor.take(ISSUE).unwrap_err();
    assert!(
        refused.contains(&lane::issue_key(PROJECT, ISSUE)),
        "{refused}"
    );
    project.check(held);

    let local = contributor.take(OTHER).unwrap();
    project.check([Some(Waiting), None, Some(Claimed)]);
    contributor.publish(&local);
    let waiting = [Some(Waiting), None, Some(Waiting)];
    project.check(waiting);

    project.advance(lane::SILENT_FOR);
    let asked = lane::ask_holder(
        &successor.harness.store(),
        &Drafts {
            gh: successor.gh.clone(),
            repo: successor.repo.clone(),
            git_limit: lane::DEFAULT_GIT_LIMIT,
        },
        &lane::issue_key(PROJECT, ISSUE),
        successor.harness.clock.now(),
    )
    .unwrap();
    assert!(asked.now_asked && !asked.can_be_taken);
    assert_eq!(asked.holder.as_deref(), Some(first));
    assert!(gh.pr_file(CHANGE, "said").contains(&format!("@{first}")));
    project.check(waiting);
    let early = successor.take(ISSUE).unwrap_err();
    assert!(early.contains("has until"), "{early}");
    project.check(waiting);
    project.advance(lane::ANSWER_WITHIN);
    let claim = successor.take(ISSUE).unwrap();
    project.check([Some(Waiting), Some(Claimed), Some(Waiting)]);
    assert!(silent.work(None, goes_silent).is_empty());
    project.check([Some(Dropped), Some(Claimed), Some(Waiting)]);

    gh.decides_on_reviews(CHANGE, "REVIEW_REQUIRED");
    successor.publish(&claim);
    let reviewing = [Some(Dropped), Some(Waiting), Some(Waiting)];
    project.check(reviewing);
    gh.checks_on_head(CHANGE, PASSED_TEST);
    project.advance(EVERY);
    successor.poll();
    let why = pull_requests::answers_of_the_wait(&successor.harness, claim.unit.id);
    assert!(why.contains("waits for an approving review"), "{why}");
    assert_eq!(gh.called("pr merge"), 0);
    project.check(reviewing);
    assert!(project.writes(next));
    assert_ne!(gh.pr_file(CHANGE, "author"), next);
    gh.reviewed_by(CHANGE, next, "APPROVED");
    gh.decides_on_reviews(CHANGE, "APPROVED");
    project.advance(EVERY);
    successor.poll();
    let settled = successor.work(None, factory_merges);
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    project.check([Some(Dropped), Some(Done), Some(Waiting)]);
    assert_eq!(gh.called("pr merge"), 1);
    assert_eq!(gh.pr_file(CHANGE, "state"), "MERGED");
    assert_eq!(
        git(
            &gh.origin,
            &["rev-list", &format!("{}..main", project.base)]
        ),
        gh.merge_commit(CHANGE)
    );
    let reviews: Value = serde_json::from_str(&gh.pr_file(CHANGE, "reviews")).unwrap();
    let review = &reviews[0];
    assert_eq!(review["state"], "APPROVED");
    assert_eq!(review["author"]["login"], next);
    assert_eq!(review["commit"]["oid"], gh.pr_file(CHANGE, "merged_head"));
    let tree = |commit: &str| git(&gh.origin, &["rev-parse", &format!("{commit}^{{tree}}")]);
    assert_eq!(tree("main"), tree(&gh.pr_file(CHANGE, "merged_head")));
    assert_eq!(
        git(&gh.origin, &["show", "main:greeting.txt"]),
        "hello, world"
    );
    assert_eq!(
        git(
            &gh.origin,
            &["show", &format!("{}:notes.txt", gh.head_of(CONTRIBUTION))]
        ),
        "from the fork"
    );
    End {
        project_tree: tree("main"),
        fork_tree: tree(&gh.head_of(CONTRIBUTION)),
        states: project.factories().map(|factory| factory.units()[0].state),
        pulls: gh
            .pull_requests()
            .into_iter()
            .map(|n| (gh.pr_file(n, "state"), gh.is_draft(n)))
            .collect(),
    }
}

#[test]
fn two_maintainers_and_a_contributor_share_one_project_in_either_order() {
    let started = os::call_began();
    check_permissions();
    assert_eq!(rehearse("east", "west"), rehearse("west", "east"));
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}
