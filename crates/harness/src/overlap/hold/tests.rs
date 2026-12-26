#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::LazyLock;

use jiff::SignedDuration;
use lane::{Clock, Issues, LaneKind, Mode, Programs};
use tracker::{Claim, Cursor, HandOff, LanderTakes, NewUnit, NewsKind, On, Outside, Unit, UnitId};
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
    Ok(Outcome::finished("nothing to change"))
}

struct World {
    harness: Harness,
    fake: FakeGh,
}

struct Listed {
    number: u64,
    body: String,
    blocked: bool,
    closed_by: Vec<serde_json::Value>,
}

fn open_pull_request(number: u64, branch: &str) -> serde_json::Value {
    json!({
        "number": number, "state": "OPEN", "headRefName": branch,
        "isCrossRepository": false, "repository": {"nameWithOwner": REPO},
    })
}

fn names(number: u64, files: &[&str]) -> Listed {
    Listed {
        number,
        body: format!("Change {}.", files.join(" and ")),
        blocked: false,
        closed_by: Vec::new(),
    }
}

static SEEDED: LazyLock<Vec<(PathBuf, Vec<u8>)>> = LazyLock::new(|| {
    let harness = Harness::new();
    let root = &harness.root;
    std::fs::create_dir_all(root.join("src")).unwrap();
    for number in 0..10 {
        std::fs::write(root.join(format!("src/{number}.rs")), "seed\n").unwrap();
    }
    support::git(root, &["add", "-A"]);
    support::git(root, &["commit", "-q", "-m", "seed"]);
    support::git(root, &["push", "-q", "origin", "HEAD:main"]);
    let mut files = Vec::new();
    let mut folders = vec![root.clone(), harness.origin.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if !path.ends_with("config") {
                let content = std::fs::read(&path).unwrap();
                let file = path.strip_prefix(harness.dir.path()).unwrap();
                files.push((file.to_owned(), content));
            }
        }
    }
    files
});

impl World {
    fn new(listed: &[Listed]) -> World {
        let harness = Harness::new();
        for (file, content) in &*SEEDED {
            let file = harness.dir.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }
        let fake = FakeGh::new(&harness);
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
            record["closedByPullRequestsReferences"] = json!({"nodes": issue.closed_by});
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

    fn pushed_elsewhere(&self, branch: &str, files: &[&str]) {
        let other = self.harness.state_dir.join(branch);
        let origin = support::git(&self.harness.root, &["remote", "get-url", "origin"]);
        let at = other.to_str().unwrap();
        support::git(&self.harness.root, &["clone", "-q", &origin, at]);
        support::git(&other, &["switch", "-q", "-c", branch, "origin/main"]);
        for file in files {
            std::fs::write(other.join(file), "changed\n").unwrap();
        }
        let author = ["-c", "user.name=t", "-c", "user.email=t@localhost"];
        let commit = ["commit", "-q", "-a", "-m", "change"];
        support::git(&other, &[&author[..], &commit[..]].concat());
        support::git(&other, &["push", "-q", "origin", branch]);
    }

    fn fetches(&self) {
        support::git(&self.harness.root, &["fetch", "-q", "origin"]);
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
            tracker.prioritize(id, priority, now).unwrap();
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

    fn listing(&self, queue: &IssueQueue) -> IssueListing {
        let gh = self.fake.gh();
        let issues = Issues::new(&gh, &self.harness.root, REPO);
        queue
            .listing(&issues, &self.harness.store(), self.harness.clock.now())
            .unwrap()
    }

    fn held(&self) -> BTreeMap<u64, String> {
        let holds = self.listing(&QUEUE).factory_holds;
        holds.into_iter().map(|(n, hold)| (n, hold.why)).collect()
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

const CONFLICT_ENDS: &str = "it ends the conflicts";

impl World {
    fn exempts(&self, number: u64) {
        let now = self.harness.clock.now();
        let overseer = tracker::Acting::new("overseer-1", CONFLICT_ENDS).unwrap();
        let mut store = self.harness.store();
        Tracker::new(&mut store)
            .acting(&overseer)
            .exempt(&issue_key(REPO, number), now)
            .unwrap();
    }

    fn unexempts(&self, number: u64) {
        let now = self.harness.clock.now();
        self.tracked(|tracker| tracker.unexempt(&issue_key(REPO, number), now))
            .unwrap();
    }

    fn held_in_line(&self) -> (Option<UnitId>, Vec<UnitId>) {
        let (store, now) = (self.harness.store(), self.harness.clock.now());
        let units = self.tracked(|tracker| tracker.list(None)).unwrap();
        let (first, held) = held_units(&store, REPO, &self.listing(&QUEUE), &units, now).unwrap();
        (first, held.into_keys().collect())
    }

    fn looks_under(&self, queue: &IssueQueue) {
        let (store, now) = (self.harness.store(), self.harness.clock.now());
        let listing = self.listing(queue);
        self.tracked(|tracker| look(tracker, &store, REPO, &listing, now))
            .unwrap();
    }

    fn looks_after(&self, minutes: i64) -> Vec<(UnitId, String)> {
        self.harness
            .clock
            .advance(SignedDuration::from_mins(minutes));
        self.looks_under(&QUEUE);
        self.told()
    }

    fn told(&self) -> Vec<(UnitId, String)> {
        let (store, now) = (self.harness.store(), self.harness.clock.now());
        tracker::news(store.sql().unwrap(), Cursor::START, now, "")
            .unwrap()
            .items
            .into_iter()
            .filter(|item| item.kind == NewsKind::HeldLong)
            .map(|item| (item.unit.unwrap(), item.says))
            .collect()
    }
}

#[test]
fn an_exempted_issue_is_taken_while_another_stays_held_and_an_exemption_taken_back_holds_again() {
    let world = World::new(&[
        names(61, &["src/0.rs"]),
        names(62, &["src/0.rs"]),
        names(63, &["src/1.rs"]),
    ]);
    world.in_flight(50, &["src/0.rs"]);
    assert!(world.held().keys().eq(&[61, 62]));
    world.exempts(62);
    assert!(world.held().keys().eq(&[61]));
    world.unexempts(62);
    assert!(world.held().keys().eq(&[61, 62]));
    world.exempts(62);
    assert_eq!(
        [(); 3].map(|()| world.takes()),
        [Some(62), Some(63), Some(61)],
        "in the order of their numbers, and the held one only when nothing else is left"
    );
}

#[test]
fn an_exempted_queued_unit_is_taken_by_its_priority_and_alone_keeps_the_rest_held() {
    let world = World::new(&[
        names(61, &["src/0.rs"]),
        names(62, &["src/0.rs"]),
        names(63, &["src/1.rs"]),
    ]);
    world.queued(62, &[crate::READY], 0);
    world.in_flight(50, &["src/0.rs"]);
    world.exempts(62);
    world.queued(63, &[crate::READY], 5);
    assert_eq!(world.takes(), Some(63), "an exemption is no priority");
    assert!(
        world.held().keys().eq(&[61]),
        "an exempted issue counts as one left to take"
    );
    assert_eq!(world.takes(), Some(62));
}

#[test]
fn the_watch_follows_every_held_unit_and_finds_the_first_that_could_go() {
    let blocked = Listed {
        blocked: true,
        ..names(60, &["src/9.rs"])
    };
    let world = World::new(&[
        blocked,
        names(61, &["src/0.rs"]),
        names(62, &["src/0.rs"]),
        names(63, &["src/0.rs"]),
        names(64, &["src/1.rs"]),
        names(65, &["src/0.rs"]),
        Listed {
            closed_by: vec![open_pull_request(7, "elsewhere")],
            ..names(66, &["src/9.rs"])
        },
    ]);
    world.in_flight(50, &["src/0.rs"]);
    world.queued(60, &[crate::READY], 9);
    world.queued(66, &[crate::READY], 8);
    let usual = world.queued(61, &[crate::READY], 0);
    assert_eq!(world.held_in_line(), (Some(usual), vec![usual]));
    let urgent = world.queued(62, &[crate::READY], 5);
    let less = world.queued(63, &[crate::READY], 2);
    assert_eq!(
        world.held_in_line(),
        (Some(urgent), vec![usual, urgent, less])
    );
    let free = world.queued(64, &[crate::READY], 7);
    assert_eq!(
        world.held_in_line(),
        (Some(free), vec![usual, urgent, less])
    );
    world.exempts(62);
    assert_eq!(world.held_in_line(), (Some(free), vec![usual, less]));
}

#[test]
fn a_unit_held_before_it_was_prioritized_is_told_at_the_next_look_with_the_time_the_hold_began() {
    let world = World::new(&[
        names(61, &["src/0.rs"]),
        names(62, &["src/0.rs"]),
        names(63, &["src/1.rs"]),
    ]);
    world.in_flight(50, &["src/0.rs"]);
    let ahead = world.queued(61, &[crate::READY], 0);
    let unit = world.queued(62, &[crate::READY], 0);
    let began = world.harness.clock.now();
    assert!(world.looks_after(0).is_empty());
    let first_told = world.looks_after(120);
    assert!(
        matches!(first_told.as_slice(), [(told, _)] if *told == ahead),
        "{first_told:?}"
    );

    world.queued(62, &[crate::READY], 5);
    let told = world.looks_after(5);
    let [_, (now_first, says)] = told.as_slice() else {
        panic!("{told:?}");
    };
    assert_eq!(*now_first, unit);
    assert!(says.contains(&format!("since {began}")), "{says}");

    world.queued(62, &[crate::READY], 0);
    assert_eq!(world.looks_after(5), told, "its hold still stands");
    world.queued(62, &[crate::READY], 5);
    assert_eq!(world.looks_after(90), told, "one hold is told once");
}

#[test]
fn the_only_held_unit_is_told_after_an_hour_that_no_unreadable_hold_starts_again() {
    let unreadable = IssueQueue {
        holds: Some(|_| Err(String::from("cannot read the checkout"))),
        ..QUEUE
    };
    let world = World::new(&[names(61, &["src/0.rs"]), names(62, &["src/1.rs"])]);
    world.in_flight(50, &["src/0.rs"]);
    let unit = world.queued(61, &[crate::READY], 0);
    assert!(world.looks_after(0).is_empty());
    world.looks_under(&unreadable);
    assert!(world.looks_after(60).is_empty());
    let told = world.looks_after(5);
    assert!(
        matches!(told.as_slice(), [(only, says)] if *only == unit && says.contains("src/0.rs")),
        "{told:?}"
    );
    world.looks_under(&unreadable);
    assert_eq!(world.looks_after(65), told);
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
    assert_eq!(
        world.listing(&QUEUE).factory_holds[&61].waits_on,
        [one, other].map(|unit| format!("Change it first (unit {unit})")),
        "`status` counts the issues each unit holds"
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
fn when_every_issue_overlaps_as_much_the_one_with_the_highest_kept_priority_goes() {
    let world = World::new(&[names(61, &["src/0.rs"]), names(62, &["src/0.rs"])]);
    world.in_flight(50, &["src/0.rs"]);
    assert_eq!(world.held().into_keys().collect::<Vec<_>>(), [62]);
    let now = world.harness.clock.now();
    world
        .tracked(|tracker| {
            tracker.prioritize_issue(&issue_key(REPO, 62), tracker::NewPriority::First, now)
        })
        .unwrap();
    assert_eq!(world.held().into_keys().collect::<Vec<_>>(), [61]);
}

#[test]
fn when_every_issue_overlaps_as_much_the_priority_of_a_dropped_unit_does_not_count() {
    let world = World::new(&[names(61, &["src/0.rs"]), names(62, &["src/0.rs"])]);
    world.in_flight(50, &["src/0.rs"]);
    let unit = world.queued(62, &[], 50);
    assert_eq!(world.held().into_keys().collect::<Vec<_>>(), [61]);
    let now = world.harness.clock.now();
    world
        .tracked(|tracker| tracker.drop_unit(unit, "not wanted", now))
        .unwrap();
    assert_eq!(world.held().into_keys().collect::<Vec<_>>(), [62]);
}

#[test]
fn a_reason_names_the_first_files_and_counts_the_rest() {
    let at_tip: BTreeSet<String> = (10..22).map(|number| format!("src/{number}.rs")).collect();
    let unit = UnitSeen::Here(mining::NamedUnit {
        title: String::from("Move the sources"),
        unit: UnitId(7),
    });
    let overlap = Overlap::of("All of src/.", &at_tip, &[(unit, at_tip.clone())]).unwrap();
    let why = overlap.reason();
    assert!(
        why.starts_with("Move the sources (unit 7), which is changing src/10.rs, src/11.rs")
            && why.ends_with("src/19.rs and 2 more"),
        "{why}"
    );
}

fn taken_elsewhere(closed_by: Vec<serde_json::Value>) -> Listed {
    Listed {
        closed_by,
        ..names(50, &["src/0.rs"])
    }
}

#[test]
fn an_issue_is_held_while_another_machines_open_pull_request_changes_its_files() {
    let world = World::new(&[
        taken_elsewhere(vec![open_pull_request(7, "elsewhere")]),
        names(61, &["src/0.rs", "src/1.rs"]),
        names(62, &["src/2.rs"]),
    ]);
    world.pushed_elsewhere("elsewhere", &["src/0.rs"]);
    assert!(
        world.held().is_empty(),
        "a branch that is not fetched holds nothing back"
    );
    world.fetches();
    assert_eq!(
        world.held(),
        BTreeMap::from([(
            61,
            String::from("pull request #7 for issue 50 (#50), which is changing src/0.rs")
        )])
    );
    world.lists(&[names(61, &["src/0.rs"]), names(62, &["src/2.rs"])]);
    assert!(world.held().is_empty(), "GitHub no longer lists it");
    assert_eq!(world.takes(), Some(61));
}

#[test]
fn only_an_open_pull_request_from_a_branch_of_this_repository_holds_an_issue_back() {
    let with = |field: &str, value: serde_json::Value| {
        let mut changed = open_pull_request(7, "elsewhere");
        changed[field] = value;
        changed
    };
    let world = World::new(&[]);
    world.pushed_elsewhere("elsewhere", &["src/0.rs"]);
    world.fetches();
    for (closed_by, held) in [
        (open_pull_request(7, "elsewhere"), true),
        (with("state", json!("MERGED")), false),
        (with("state", json!("CLOSED")), false),
        (with("isCrossRepository", json!(true)), false),
        (
            with("repository", json!({"nameWithOwner": "o/other"})),
            false,
        ),
        (serde_json::Value::Null, false),
    ] {
        world.lists(&[
            taken_elsewhere(vec![closed_by.clone()]),
            names(61, &["src/0.rs"]),
            names(62, &["src/2.rs"]),
        ]);
        assert_eq!(world.held().contains_key(&61), held, "{closed_by}");
    }
}

#[test]
fn an_issue_another_machine_took_does_not_count_as_one_left_to_take() {
    let world = World::new(&[
        Listed {
            closed_by: vec![open_pull_request(7, "elsewhere")],
            ..names(50, &["src/9.rs"])
        },
        names(61, &["src/0.rs"]),
        names(62, &["src/0.rs", "src/1.rs"]),
    ]);
    world.pushed_elsewhere("elsewhere", &["src/0.rs"]);
    world.fetches();
    let held = world.held();
    assert!(held.keys().eq(&[61]), "{held:?}");
}

#[test]
fn a_pull_request_of_this_machines_own_unit_holds_nothing_back_once_the_unit_is_let_go() {
    let world = World::new(&[
        taken_elsewhere(vec![open_pull_request(7, "own")]),
        names(61, &["src/0.rs"]),
        names(62, &["src/2.rs"]),
    ]);
    world.pushed_elsewhere("own", &["src/0.rs"]);
    world.fetches();
    let own = world.in_flight(50, &[]);
    assert!(
        world.held().is_empty(),
        "the unit's own work tree says what it changes"
    );
    let now = world.harness.clock.now();
    world
        .tracked(|tracker| tracker.release(own.unit.id, own.attempt, "let go", now))
        .unwrap();
    assert!(
        world.held().contains_key(&61),
        "the unit here never opened pull request #7, so another machine did"
    );
    let store = world.harness.store();
    let sql = store.sql().unwrap();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         VALUES (?1, ?2, 1, ?3, '{}', 0)",
        (own.unit.id.0, own.attempt, tracker::PULL_REQUEST_STEP),
    )
    .unwrap();
    sql.execute(
        "UPDATE effect SET result = '{\"number\": 7}', ended_at = 0 WHERE id = ?1",
        [sql.last_insert_rowid()],
    )
    .unwrap();
    assert!(world.held().is_empty());
}
