#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Clock, FoundOutside, LookOutside};
use support::fake_gh::{FakeGh, fork_opens_from};
use support::{Harness, git, push_elsewhere, remote_head};
use tracker::{CarriedUnit, Tracker, UnitId};

struct World {
    harness: Harness,
    gh: FakeGh,
}

impl World {
    fn new() -> World {
        let harness = Harness::new();
        harness.claim("greet");
        World {
            gh: FakeGh::new(&harness),
            harness,
        }
    }

    fn carried(&self) -> CarriedUnit {
        CarriedUnit {
            asked_github: true,
            ..tracker::carried_unit(&self.harness.sql(), UnitId(1)).unwrap()
        }
    }

    fn finds(&self, carried: &CarriedUnit) -> FoundOutside {
        let repo = lane::Repo::new(&self.harness.root);
        LookOutside::new(&self.gh.gh(), &repo)
            .unwrap()
            .find(carried)
            .unwrap()
    }

    fn commits_on_the_branch(&self) -> String {
        let root = &self.harness.root;
        let branch = self.harness.branch(1);
        git(root, &["checkout", "-q", "-b", &branch]);
        std::fs::write(root.join("work.txt"), "work").unwrap();
        git(root, &["add", "work.txt"]);
        git(root, &["commit", "-q", "-m", "work"]);
        let commit = git(root, &["rev-parse", "HEAD"]);
        git(root, &["push", "-q", "origin", &branch]);
        git(root, &["checkout", "-q", "main"]);
        commit
    }

    fn opens(&self) {
        let branch = self.harness.branch(1);
        self.gh.run(&[
            "pr", "create", "--head", &branch, "--title", "t", "--body", "b",
        ]);
    }

    fn an_earlier_unit_opened_a_pull_request(&self) {
        let claimed = self.harness.clock.now();
        self.gh.now(claimed - SignedDuration::from_hours(1));
        self.commits_on_the_branch();
        self.opens();
        self.gh.now(claimed);
    }

    fn deletes_the_branch(&self) {
        let (root, branch) = (&self.harness.root, self.harness.branch(1));
        git(root, &["branch", "-q", "-D", &branch]);
        git(root, &["push", "-q", "origin", "--delete", &branch]);
    }

    fn an_earlier_unit_landed_from_the_branch(&self) {
        self.an_earlier_unit_opened_a_pull_request();
        self.gh.owner_merges(1, "--squash");
        self.deletes_the_branch();
    }

    fn a_minute_passes(&self) {
        self.harness.clock.advance(SignedDuration::from_mins(1));
        self.gh.now(self.harness.clock.now());
    }
}

#[test]
fn a_commit_on_the_remote_branch_landed_and_one_that_is_not_there_did_not() {
    let world = World::new();
    push_elsewhere(&world.harness.origin, "other.txt", "x");
    let landed = remote_head(&world.harness);
    let mut carried = world.carried();
    carried.may_have_landed_as = vec!["0".repeat(40), landed.clone()];
    assert_eq!(
        world.finds(&carried),
        FoundOutside::Landed {
            commit: landed,
            by: None
        }
    );
    carried.may_have_landed_as.pop();
    assert_eq!(world.finds(&carried), FoundOutside::Nothing);
}

#[test]
fn an_open_pull_request_is_found_and_once_merged_its_merge_commit_is_where_the_unit_landed() {
    let world = World::new();
    world.commits_on_the_branch();
    world.opens();
    let found = world.finds(&world.carried());
    assert!(
        matches!(&found, FoundOutside::PullRequest { url } if url.ends_with("/pull/1")),
        "{found:?}"
    );
    world.gh.owner_merges(1, "--squash");
    let found = world.finds(&world.carried());
    let FoundOutside::Landed {
        commit,
        by: Some(by),
    } = found
    else {
        panic!("{found:?}");
    };
    assert_eq!(commit, world.gh.merge_commit(1).trim());
    assert!(by.ends_with("/pull/1"), "{by}");
}

#[test]
fn a_forks_pull_request_from_a_branch_of_the_same_name_is_not_the_units() {
    let world = World::new();
    fork_opens_from(&world.gh.state, &world.harness.branch(1), "", "[]");
    assert_eq!(world.finds(&world.carried()), FoundOutside::Nothing);
}

#[test]
fn work_on_the_remote_branch_alone_is_found_and_brought_here_to_resume_from() {
    let world = World::new();
    let commit = world.commits_on_the_branch();
    let (root, branch) = (&world.harness.root, world.harness.branch(1));
    git(root, &["branch", "-q", "-D", &branch]);
    assert_eq!(
        world.finds(&world.carried()),
        FoundOutside::Branch {
            commit: commit.clone()
        }
    );
    let (gh, repo) = (world.gh.gh(), lane::Repo::new(root));
    let outside = LookOutside::new(&gh, &repo).unwrap();
    outside.keep_a_branch_to_resume_from(&branch).unwrap();
    assert_eq!(git(root, &["rev-parse", &branch]), commit);
}

#[test]
fn a_unit_that_never_asked_github_is_not_asked_about_there() {
    let world = World::new();
    let carried = CarriedUnit {
        asked_github: false,
        ..world.carried()
    };
    assert_eq!(world.finds(&carried), FoundOutside::Nothing);
    assert!(world.gh.calls().is_empty(), "{:?}", world.gh.calls());
}

#[test]
fn a_landing_somebody_asks_for_is_looked_for_on_github_though_the_unit_never_asked_there() {
    let world = World::new();
    let carried = CarriedUnit {
        asked_github: false,
        ..world.carried()
    };
    world.commits_on_the_branch();
    world.opens();
    world.gh.owner_merges(1, "--squash");
    let (gh, repo) = (world.gh.gh(), lane::Repo::new(&world.harness.root));
    let outside = LookOutside::new(&gh, &repo).unwrap();
    let landed = format!("{:?}", outside.landed(&carried, &[]).unwrap());
    let merged = world.gh.merge_commit(1);
    assert!(landed.contains(merged.trim()), "{landed}");
}

#[test]
fn a_closed_issue_whose_unit_landed_nothing_is_told_from_one_still_open() {
    let world = World::new();
    let mut carried = world.carried();
    carried.unit.key = Some(String::from("github:o/r#7"));
    assert_eq!(world.finds(&carried), FoundOutside::Nothing);
    std::fs::write(world.gh.state.join("closed_issues"), "7\n").unwrap();
    assert_eq!(
        world.finds(&carried),
        FoundOutside::IssueClosed {
            key: String::from("github:o/r#7")
        }
    );
}

#[test]
fn a_pull_request_merged_before_the_units_claim_is_not_its_landing_when_it_has_only_commits() {
    let world = World::new();
    world.an_earlier_unit_landed_from_the_branch();
    assert_eq!(world.finds(&world.carried()), FoundOutside::Nothing);
    let commit = world.commits_on_the_branch();
    assert_eq!(
        world.finds(&world.carried()),
        FoundOutside::Branch { commit }
    );
}

#[test]
fn a_pull_request_merged_before_the_units_claim_does_not_hide_the_one_it_has_open() {
    let world = World::new();
    world.an_earlier_unit_landed_from_the_branch();
    world.commits_on_the_branch();
    world.opens();
    let found = world.finds(&world.carried());
    assert!(
        matches!(&found, FoundOutside::PullRequest { url } if url.ends_with("/pull/2")),
        "{found:?}"
    );
}

#[test]
fn an_older_pull_request_the_unit_recorded_as_its_own_is_its_landing() {
    let world = World::new();
    world.an_earlier_unit_landed_from_the_branch();
    let mut carried = world.carried();
    carried.pull_requests = vec![1];
    let found = world.finds(&carried);
    assert!(
        matches!(&found, FoundOutside::Landed { by: Some(by), .. } if by.ends_with("/pull/1")),
        "{found:?}"
    );
}

#[test]
fn the_units_own_closed_pull_request_is_told_until_the_owner_sends_the_unit_back() {
    let world = World::new();
    let commit = world.commits_on_the_branch();
    world.opens();
    world.a_minute_passes();
    world.gh.run(&["pr", "close", "1"]);
    let found = world.finds(&world.carried());
    assert!(
        matches!(&found, FoundOutside::PullRequestClosed { url } if url.ends_with("/pull/1")),
        "{found:?}"
    );

    world.a_minute_passes();
    let now = world.harness.clock.now();
    let mut store = world.harness.store();
    let mut tracker = Tracker::new(&mut store);
    tracker.set_aside(UnitId(1), 1, "closed", now).unwrap();
    tracker.unpark(UnitId(1), "try again", now).unwrap();
    assert_eq!(
        world.finds(&world.carried()),
        FoundOutside::Branch { commit }
    );

    world.opens();
    let found = world.finds(&world.carried());
    assert!(
        matches!(&found, FoundOutside::PullRequest { url } if url.ends_with("/pull/2")),
        "{found:?}"
    );
}

#[test]
fn a_pull_request_closed_before_the_units_claim_does_not_stop_it() {
    let world = World::new();
    world.an_earlier_unit_opened_a_pull_request();
    world.gh.run(&["pr", "close", "1"]);
    assert!(matches!(
        world.finds(&world.carried()),
        FoundOutside::Branch { .. }
    ));
}
