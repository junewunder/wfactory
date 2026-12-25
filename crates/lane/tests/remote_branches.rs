#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use lane::{
    BranchKept, Clock, DEFAULT_GIT_LIMIT, DeletedBranches, Gh, Leftovers, Mode, RemoteBranches,
};
use pull_requests::{EVERY, Lane, add, unit};
use rusqlite::params;
use support::fake_gh::{FakeGh, fork_opens_from};
use support::{Harness, SessionPlan, git};
use tracker::{NewUnit, Tracker, UnitId};

const HUNDRED: usize = 100;
const HANDFUL: usize = 5;

struct World {
    harness: Harness,
    fake: FakeGh,
    base: String,
}

impl World {
    fn new() -> World {
        let harness = Harness::new();
        World {
            fake: FakeGh::new(&harness),
            base: support::remote_head(&harness),
            harness,
        }
    }

    fn with<T>(&self, work: impl FnOnce(&RemoteBranches<'_>) -> T) -> T {
        let gh: Gh = self.fake.gh();
        work(&RemoteBranches {
            gh: &gh,
            repo: &lane::Repo::new(&self.harness.root),
            git_limit: DEFAULT_GIT_LIMIT,
        })
    }

    fn looks(&self) -> Leftovers {
        self.with(|branches| branches.leftovers(&self.harness.store()).unwrap())
    }

    fn deletes(&self, leftovers: Leftovers) -> DeletedBranches {
        let ended = self.with(|branches| branches.delete(leftovers.of_done_units));
        assert!(ended.failed.is_none(), "{ended:?}");
        ended
    }

    fn sets(&self, branch: &str, commit: &str) {
        let name = format!("refs/heads/{branch}");
        git(&self.harness.origin, &["update-ref", &name, commit]);
    }

    fn tip(&self, branch: &str) -> Option<String> {
        support::git(
            &self.harness.origin,
            &[
                "for-each-ref",
                "--format=%(objectname)",
                &format!("refs/heads/{branch}"),
            ],
        )
        .lines()
        .next()
        .map(str::to_owned)
    }

    fn commits_on(&self, commit: &str) -> String {
        let tree = format!("{commit}^{{tree}}");
        let message = "what a person adds";
        git(
            &self.harness.origin,
            &["commit-tree", &tree, "-p", commit, "-m", message],
        )
    }

    fn ended_unit(&self, title: &str, key: Option<&str>, state: &str, landed: &str) -> String {
        let now = self.harness.clock.now();
        let new = NewUnit {
            title,
            kind: "unit",
            ..NewUnit::default()
        };
        let mut store = self.harness.store();
        let mut tracker = Tracker::new(&mut store);
        let id = match key {
            Some(key) => tracker.ensure_outside(key, &new, now).unwrap().id(),
            None => tracker.add(title, "", "unit", now).unwrap(),
        };
        let sql = self.harness.sql();
        let pushed = serde_json::json!({"pushed": "to", "head": self.base}).to_string();
        let merged = serde_json::json!({"commit": landed, "number": 1}).to_string();
        for (seq, kind, input, result) in [
            (0, lane::PULL_REQUEST_PUSH_STEP, "{}", pushed.as_str()),
            (1, tracker::PULL_REQUEST_LANDED_STEP, merged.as_str(), "{}"),
        ] {
            sql.execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, 1, ?2, ?3, ?4, 0)",
                params![id.0, seq, kind, input],
            )
            .unwrap();
            sql.execute(
                "UPDATE effect SET result = ?1, ended_at = 1 WHERE unit = ?2 AND seq = ?3",
                params![result, id.0, seq],
            )
            .unwrap();
        }
        sql.execute(
            "UPDATE unit SET state = ?2, attempt = 1 WHERE id = ?1",
            params![id.0, state],
        )
        .unwrap();
        let branch = tracker::branch_of(&sql, id).unwrap();
        self.sets(&branch, &self.base);
        branch
    }

    fn landed(&self, title: &str) -> String {
        self.ended_unit(title, None, "done", &self.base)
    }

    fn lands_a_unit_through_a_pull_request(&self) -> (UnitId, String) {
        let lane = Lane::new(&self.harness, &self.fake);
        let id = add(&self.harness, "owner");
        self.harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::UntilEmpty);
        self.fake.owner_merges(1, "--squash");
        self.harness.clock.advance(EVERY);
        lane.work(Mode::UntilEmpty);
        assert_eq!(
            unit(&self.harness, id).state,
            machines::unit::State::Done,
            "the unit landed"
        );
        (id, self.harness.branch(id.0))
    }
}

fn kept_of(leftovers: &Leftovers, branch: &str) -> Option<BranchKept> {
    let found = leftovers
        .of_done_units
        .iter()
        .find(|leftover| leftover.branch == branch);
    found
        .unwrap_or_else(|| panic!("{branch} is not in {leftovers:?}"))
        .kept
        .clone()
}

#[test]
fn a_landed_units_branch_goes_and_one_a_person_pushed_to_after_the_landing_is_kept_and_named() {
    let world = World::new();
    let (id, branch) = world.lands_a_unit_through_a_pull_request();
    let pushed = world.tip(&branch).expect("the landing itself deletes none");
    let looked_before = world.looks();
    assert_eq!(kept_of(&looked_before, &branch), None);

    let theirs = world.commits_on(&pushed);
    world.sets(&branch, &theirs);
    let ended = world.deletes(looked_before);
    assert!(ended.deleted.is_empty(), "{ended:?}");
    assert!(
        matches!(&ended.kept[0].kept, Some(BranchKept::PushRefused { why }) if why.contains("stale info")),
        "a push between the look and the delete is refused by the remote: {ended:?}"
    );
    let since = Some(BranchKept::PushedToSince {
        last_pushed: pushed.clone(),
    });
    assert_eq!(kept_of(&world.looks(), &branch), since);
    let (ended, log) = support::captured(|| world.deletes(world.looks()));
    assert_eq!(ended.kept[0].branch, branch);
    assert_eq!(log.named("remote_branch.kept")[0]["branch"], branch);
    assert_eq!(world.tip(&branch), Some(theirs));

    world.sets(&branch, &pushed);
    let (ended, log) = support::captured(|| world.deletes(world.looks()));
    assert_eq!(ended.deleted[0].unit, id);
    assert_eq!(world.tip(&branch), None);
    let logged = &log.named("remote_branch.deleted")[0];
    assert_eq!((&logged["branch"], &logged["commit"]), (&branch, &pushed));
    assert_eq!(world.looks(), Leftovers::default());
}

#[test]
fn only_branches_of_done_units_whose_landing_the_base_holds_and_no_pull_request_needs_go() {
    let world = World::new();
    let never_pushed_to_main = world.commits_on(&world.base);
    let goes = world.landed("goes");
    let elsewhere = world.ended_unit("not on main", None, "done", &never_pushed_to_main);
    let base_of_another = world.landed("base of another");
    let still_open = world.landed("still open");
    let as_a_fork_named_its_own = world.landed("as a fork named its own");
    let others = [
        world.ended_unit("stuck", None, "stuck", &world.base),
        world.ended_unit("dropped", None, "dropped", &world.base),
        String::from("wf/made-by-another-machine"),
    ];
    world.sets(&others[2], &world.base);
    world.sets("a-persons-own", &world.base);
    let stacked = world
        .fake
        .opened("a-persons-own", "stacked on a unit's branch");
    std::fs::write(world.fake.pr(stacked).join("base"), &base_of_another).unwrap();
    let from_it = world.fake.opened(&still_open, "still open");
    fork_opens_from(&world.fake.state, &as_a_fork_named_its_own, "", "[]");

    let looked = world.looks();
    assert_eq!(looked.others, others.len());
    assert_eq!(
        kept_of(&looked, &elsewhere),
        Some(BranchKept::LandedCommitNotOnBase {
            landed: never_pushed_to_main,
            base: String::from("origin/main"),
        })
    );
    assert_eq!(
        kept_of(&looked, &base_of_another),
        Some(BranchKept::BaseOfPullRequest(stacked))
    );
    assert_eq!(
        kept_of(&looked, &still_open),
        Some(BranchKept::HeadOfPullRequest(from_it))
    );
    let mut deleted: Vec<String> = world
        .deletes(looked)
        .deleted
        .into_iter()
        .map(|one| one.branch)
        .collect();
    deleted.sort();
    let mut expected = vec![goes, as_a_fork_named_its_own];
    expected.sort();
    assert_eq!(deleted, expected);
    let stay = [&elsewhere, &base_of_another, &still_open];
    for branch in others.iter().chain(stay) {
        assert_eq!(world.tip(branch).as_ref(), Some(&world.base), "{branch}");
    }
    assert!(world.tip("a-persons-own").is_some());
}

#[test]
fn a_branch_made_for_an_issue_stays_until_github_says_the_issue_is_closed() {
    let world = World::new();
    let number = world.fake.issue_opened("greet", "", &[]);
    let unread = number + 1;
    let key = lane::issue_key("o/r", number);
    let first = world.ended_unit("dropped before", Some(&key), "dropped", &world.base);
    let branch = world.ended_unit("greet", Some(&key), "done", &world.base);
    assert_eq!(first, branch, "both units of the issue share its branch");
    let of_unread = world.ended_unit(
        "of an issue GitHub cannot find",
        Some(&lane::issue_key("o/r", unread)),
        "done",
        &world.base,
    );
    let open = |number| {
        Some(BranchKept::IssueNotClosed {
            repo: String::from("o/r"),
            number,
        })
    };
    let looked = world.looks();
    assert_eq!(kept_of(&looked, &branch), open(number));
    assert_eq!(kept_of(&looked, &of_unread), open(unread));
    assert!(world.deletes(looked).deleted.is_empty());

    world.fake.run(&["issue", "close", &number.to_string()]);
    let looked = world.looks();
    assert_eq!(kept_of(&looked, &of_unread), open(unread));
    let ended = world.deletes(looked);
    assert_eq!(ended.deleted.len(), 1, "{ended:?}");
    assert_eq!(world.tip(&branch), None);
}

#[test]
fn a_branch_that_an_unfinished_unit_shares_with_a_done_one_is_left_alone() {
    let world = World::new();
    let stuck = world.ended_unit("stuck", Some("greet:the world"), "stuck", &world.base);
    let done = world.ended_unit("done", Some("greet:the-world"), "done", &world.base);
    assert_eq!(stuck, done, "two keys can give one branch name");
    let looked = world.looks();
    assert!(looked.of_done_units.is_empty(), "{looked:?}");
}

#[test]
fn an_unreachable_remote_leaves_the_landing_as_it_is_and_the_branch_goes_on_a_later_round() {
    let world = World::new();
    let (id, branch) = world.lands_a_unit_through_a_pull_request();
    let looked = world.looks();
    let away = world.harness.dir.path().join("away");
    std::fs::rename(&world.harness.origin, &away).unwrap();
    world.with(|branches| {
        branches
            .leftovers(&world.harness.store())
            .expect_err("no remote answers");
        let ended = branches.delete(looked.of_done_units);
        assert!(ended.failed.is_some(), "{ended:?}");
        assert_eq!(ended.kept[0].branch, branch);
    });
    assert_eq!(
        unit(&world.harness, id).state,
        machines::unit::State::Done,
        "the landing still counts"
    );
    std::fs::rename(&away, &world.harness.origin).unwrap();
    assert_eq!(world.deletes(world.looks()).deleted[0].branch, branch);
    assert_eq!(world.tip(&branch), None);
}

#[test]
fn a_hundred_leftovers_take_a_handful_of_pushes_and_one_refused_holds_back_no_other() {
    let world = World::new();
    let branches: Vec<String> = (0..HUNDRED)
        .map(|n| world.landed(&format!("landed {n}")))
        .collect();
    let looked = world.looks();
    let theirs = world.commits_on(&world.base);
    world.sets(&branches[0], &theirs);
    let (ended, log) = support::captured(|| world.deletes(looked));
    assert_eq!(ended.deleted.len(), HUNDRED - 1);
    assert_eq!(ended.kept.len(), 1, "{:?}", ended.kept);
    assert_eq!(world.tip(&branches[0]), Some(theirs));
    let pushes = log
        .named("git.run")
        .iter()
        .filter(|run| run["args"].starts_with("push "))
        .count();
    assert!((1..=HANDFUL).contains(&pushes), "{pushes} pushes");
}
