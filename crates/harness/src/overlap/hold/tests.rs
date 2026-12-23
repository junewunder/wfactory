#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::SignedDuration;
use lane::{Clock, Issues, LaneKind, Mode, Programs};
use tracker::{Claim, HandOff, LanderTakes, NewUnit, On, Outside, Unit, UnitId};
use wf::{Cx, IssueQueue, Outcome, Stop};

use super::*;
use crate::providers::tests::support::fake_gh::FakeGh;
use crate::providers::tests::support::{self, Harness};

const REPO: &str = "o/r";
const HELD_BY_HAND: &str = "keep";
const QUEUE: IssueQueue = IssueQueue {
    repository: |_| Ok(String::from(REPO)),
    holds: Some(holds),
    ..crate::QUEUE
};

fn finishes(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Finished {
        note: String::from("nothing to change"),
    })
}

struct World {
    harness: Harness,
    fake: FakeGh,
}

struct Listed {
    number: u64,
    body: String,
    blocked: bool,
}

fn names(number: u64, files: &[&str]) -> Listed {
    Listed {
        number,
        body: format!("Change {}.", files.join(" and ")),
        blocked: false,
    }
}

impl World {
    fn new(listed: &[Listed]) -> World {
        let harness = Harness::new();
        let fake = FakeGh::new(&harness);
        std::fs::create_dir_all(harness.root.join("src")).unwrap();
        for number in 0..10 {
            std::fs::write(harness.root.join(format!("src/{number}.rs")), "seed\n").unwrap();
        }
        support::git(&harness.root, &["add", "-A"]);
        support::git(&harness.root, &["commit", "-q", "-m", "seed"]);
        support::git(&harness.root, &["push", "-q", "origin", "HEAD:main"]);
        support::git(&harness.root, &["fetch", "-q", "origin"]);
        let world = World { harness, fake };
        world.lists(listed);
        set(&world.harness.state_dir, true).unwrap();
        world
    }

    fn lists(&self, listed: &[Listed]) {
        let mut rows = Vec::new();
        let mut records = serde_json::Map::new();
        for issue in listed {
            let row = json!({
                "number": issue.number, "title": format!("issue {}", issue.number),
                "body": issue.body, "state": "OPEN", "labels": [{"name": crate::READY}],
            });
            let mut record = row.clone();
            record["labels"] = json!({"nodes": row["labels"]});
            let blockers = if issue.blocked {
                vec![json!({"number": 900, "state": "OPEN", "repository": {"nameWithOwner": REPO}})]
            } else {
                Vec::new()
            };
            record["blockedBy"] = json!({"totalCount": blockers.len(), "nodes": blockers});
            records.insert(format!("i{}", issue.number), record);
            rows.push(row);
        }
        let graph = json!({"data": {"repository": records}}).to_string();
        for (file, text) in [
            ("issues", &json!(rows).to_string()),
            ("listing", &graph),
            ("fresh", &graph),
        ] {
            std::fs::write(self.fake.state.join(file), text).unwrap();
        }
    }

    fn tracked<T>(&self, act: impl FnOnce(&mut Tracker<'_>) -> T) -> T {
        act(&mut Tracker::new(&mut self.harness.store()))
    }

    fn in_flight(&self, number: u64, files: &[&str]) -> Claim {
        let issue = Outside::new(&issue_key(REPO, number), "Change it first", crate::KIND);
        let day = SignedDuration::from_hours(24);
        let now = self.harness.clock.now();
        let claim = self
            .tracked(|tracker| tracker.claim_outside("another lane", day, now, &[issue]))
            .unwrap()
            .unwrap();
        let tree = lane::work_tree(&self.harness.state_dir, claim.unit.id, claim.attempt);
        support::git(
            &self.harness.root,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                tree.to_str().unwrap(),
                "origin/main",
            ],
        );
        for file in files {
            std::fs::write(tree.join(file), "changed\n").unwrap();
        }
        claim
    }

    fn queued(&self, number: u64, labels: &[&str], priority: i64) -> UnitId {
        let labels: Vec<String> = labels.iter().map(|label| (*label).to_owned()).collect();
        let now = self.harness.clock.now();
        self.tracked(|tracker| {
            let id = tracker
                .ensure_outside(
                    &issue_key(REPO, number),
                    &NewUnit {
                        title: "queued",
                        kind: crate::KIND,
                        labels: &labels,
                        ..NewUnit::default()
                    },
                    now,
                )
                .unwrap()
                .id();
            tracker.prioritize(id, priority).unwrap();
            id
        })
    }

    fn takes(&self) -> Option<u64> {
        self.takes_under(&tracker::LabelFilter::default())
    }

    fn takes_under(&self, labels: &tracker::LabelFilter) -> Option<u64> {
        let mut store = self.harness.store();
        let mut setup = self.harness.setup(&mut store, &self.harness.worker);
        setup.settings.gh = self.fake.gh();
        setup.settings.labels = labels.clone();
        setup.kind = Some(LaneKind::issues("issues", QUEUE));
        let programs = Programs::new().with(crate::KIND, finishes);
        let settled = lane::work(&mut setup, &programs, Mode::Once).unwrap();
        let unit = settled.first()?.unit;
        let (unit, _) = Tracker::new(setup.store).show(unit).unwrap();
        Some(lane::issue_of_key(&unit.key.unwrap()).unwrap().number)
    }

    fn held(&self) -> BTreeMap<u64, String> {
        let gh = self.fake.gh();
        let issues = Issues::new(&gh, &self.harness.root, REPO);
        QUEUE
            .listing(&issues, &self.harness.store(), self.harness.clock.now())
            .unwrap()
            .factory_holds
    }
}

#[test]
fn a_lane_passes_over_an_overlapping_issue_until_the_unit_in_flight_lands() {
    let world = World::new(&[names(61, &["src/0.rs"]), names(62, &["src/1.rs"])]);
    let first = world.in_flight(50, &["src/0.rs"]);
    assert_eq!(
        world.held(),
        BTreeMap::from([(
            61,
            format!(
                "Change it first (unit {}), which is changing src/0.rs",
                first.unit.id
            )
        )])
    );
    assert_eq!(world.takes(), Some(62));

    world.lists(&[names(61, &["src/0.rs"]), names(63, &["src/2.rs"])]);
    let now = world.harness.clock.now();
    world
        .tracked(|tracker| tracker.finish(first.unit.id, first.attempt, "landed", now))
        .unwrap();
    assert!(world.held().is_empty());
    assert_eq!(world.takes(), Some(61));
}

#[test]
fn an_issue_stays_held_while_the_unit_is_landing() {
    let world = World::new(&[names(61, &["src/0.rs"]), names(62, &["src/1.rs"])]);
    let first = world.in_flight(50, &["src/0.rs"]);
    let tree = lane::work_tree(&world.harness.state_dir, first.unit.id, first.attempt);
    support::git(&tree, &["commit", "-q", "-a", "-m", "change"]);
    let handed = HandOff {
        commit: support::git(&tree, &["rev-parse", "HEAD"]),
        base: support::git(&tree, &["rev-parse", "origin/main"]),
        checked: json!({}),
        checks: json!([]),
        scope: None,
    };
    let now = world.harness.clock.now();
    let landing = world.tracked(|tracker| {
        tracker
            .hand_off(first.unit.id, first.attempt, &handed, now)
            .unwrap();
        tracker.take(now, None, &LanderTakes::Every).unwrap()
    });
    assert_eq!(landing.unwrap().unit.state, wf::UnitState::Landing);
    assert!(world.held().keys().eq(&[61]));
}

#[test]
fn an_overlapping_issue_is_taken_in_its_turn_while_holding_is_off() {
    let world = World::new(&[names(61, &["src/0.rs"]), names(62, &["src/1.rs"])]);
    set(&world.harness.state_dir, false).unwrap();
    set(&world.harness.state_dir, false).expect("switching off twice is no error");
    world.in_flight(50, &["src/0.rs"]);
    assert!(world.held().is_empty());
    assert_eq!(world.takes(), Some(61));
}

#[test]
fn an_issue_is_held_from_half_of_its_files_and_not_for_one_of_ten() {
    let ten: Vec<String> = (0..10).map(|number| format!("src/{number}.rs")).collect();
    let ten: Vec<&str> = ten.iter().map(String::as_str).collect();
    let world = World::new(&[
        names(61, &ten),
        names(62, &["src/0.rs", "src/1.rs"]),
        names(63, &["src/0.rs", "src/1.rs", "src/2.rs"]),
        names(64, &["src/0.rs", "src/not_there_yet.rs"]),
        names(65, &["src/not_there_yet.rs"]),
    ]);
    world.in_flight(50, &["src/0.rs"]);
    let held = world.held();
    assert!(held.keys().eq(&[62, 64]), "{held:?}");
}

#[test]
fn files_changed_by_several_units_count_together_and_each_unit_is_named() {
    let world = World::new(&[
        names(61, &["src/0.rs", "src/1.rs", "src/2.rs", "src/3.rs"]),
        names(62, &["src/9.rs"]),
    ]);
    let one = world.in_flight(50, &["src/0.rs"]).unit.id;
    let other = world.in_flight(51, &["src/0.rs", "src/1.rs"]).unit.id;
    assert_eq!(
        world.held()[&61],
        format!(
            "Change it first (unit {one}), which is changing src/0.rs; Change it first (unit {other}), which is changing src/0.rs, src/1.rs"
        )
    );
}

#[test]
fn when_every_takeable_issue_overlaps_the_least_overlapping_one_is_taken_each_time() {
    let world = World::new(&[
        names(61, &["src/0.rs"]),
        names(62, &["src/0.rs", "src/1.rs", "src/2.rs"]),
        names(63, &["src/0.rs", "src/3.rs"]),
        names(64, &["src/0.rs"]),
    ]);
    world.queued(64, &[crate::READY], 5);
    world.in_flight(50, &["src/0.rs", "src/1.rs"]);
    let held = world.held();
    assert!(held.keys().eq(&[61, 62, 64]), "{held:?}");
    assert_eq!(
        [(); 5].map(|()| world.takes()),
        [Some(63), Some(62), Some(64), Some(61), None],
        "by share, then in the order lanes take"
    );
}

#[test]
fn an_issue_no_lane_can_take_does_not_count_as_one_left_to_take() {
    let blocked = Listed {
        blocked: true,
        ..names(60, &["src/9.rs"])
    };
    let world = World::new(&[
        blocked,
        names(50, &["src/9.rs"]),
        names(61, &["src/0.rs"]),
        names(62, &["src/9.rs"]),
    ]);
    world.in_flight(50, &["src/0.rs"]);
    let waits = world.queued(62, &[crate::READY], 0);
    let now = world.harness.clock.now();
    let tomorrow = On::Time(now + SignedDuration::from_hours(24));
    world
        .tracked(|tracker| tracker.need(waits, &tomorrow, now))
        .unwrap();
    assert!(world.held().is_empty(), "{:?}", world.held());
    assert_eq!(world.takes(), Some(61));
}

#[test]
fn an_issue_waiting_for_a_time_is_left_to_take_once_the_clock_passed_in_reaches_it() {
    let world = World::new(&[names(61, &["src/0.rs"]), names(62, &["src/9.rs"])]);
    world.in_flight(50, &["src/0.rs"]);
    let waits = world.queued(62, &[crate::READY], 0);
    let now = world.harness.clock.now();
    let an_hour = SignedDuration::from_hours(1);
    world
        .tracked(|tracker| tracker.need(waits, &On::Time(now + an_hour), now))
        .unwrap();
    assert!(world.held().is_empty(), "{:?}", world.held());
    world.harness.clock.advance(an_hour);
    let held = world.held();
    assert!(held.keys().eq(&[61]), "{held:?}");
    assert_eq!(world.takes(), Some(62));
}

#[test]
fn a_lane_is_left_an_issue_with_labels_it_takes() {
    let world = World::new(&[names(61, &["src/9.rs"]), names(62, &["src/0.rs"])]);
    world.in_flight(50, &["src/0.rs"]);
    world.queued(62, &[crate::READY, HELD_BY_HAND], 0);
    assert!(world.held().contains_key(&62));
    let only = tracker::LabelFilter::only([HELD_BY_HAND]);
    assert_eq!(world.takes_under(&only), Some(62));
}

#[test]
fn when_the_issue_let_through_is_held_elsewhere_the_lane_takes_the_next_one() {
    let world = World::new(&[
        names(61, &["src/0.rs", "src/1.rs"]),
        names(62, &["src/0.rs"]),
    ]);
    world.in_flight(50, &["src/0.rs"]);
    let branch = "by-hand";
    let root = &world.harness.root;
    support::git(root, &["branch", branch, "origin/main"]);
    support::git(root, &["push", "-q", "origin", branch]);
    world
        .fake
        .gh()
        .run(
            root,
            &[
                "pr",
                "create",
                "--head",
                branch,
                "--base",
                "main",
                "--title",
                branch,
                "--body",
                &format!("Closes {REPO}#61"),
            ],
        )
        .unwrap();
    assert!(world.held().contains_key(&62));
    assert_eq!(world.takes(), Some(62));
}

#[test]
fn a_reason_names_the_first_files_and_counts_the_rest() {
    let at_tip: BTreeSet<String> = (10..22).map(|number| format!("src/{number}.rs")).collect();
    let unit = NamedUnit {
        title: String::from("Move the sources"),
        unit: UnitId(7),
    };
    let overlap = Overlap::of("All of src/.", &at_tip, &[(unit, at_tip.clone())]).unwrap();
    let why = overlap.reason();
    assert!(
        why.starts_with("Move the sources (unit 7), which is changing src/10.rs, src/11.rs")
            && why.ends_with("src/19.rs and 2 more"),
        "{why}"
    );
}
