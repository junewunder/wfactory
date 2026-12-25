use store::Store;
use tracker::{Claim, HandOff, LanderTakes, Outside, Tracker, UnitId};

use super::super::work::{Number, WORK, numbers_in};
use super::{FOUR_MINUTES, LONG, StartText, World, after, ask};
use crate::unit_stands::AskingSession;

const LEASE: jiff::SignedDuration = jiff::SignedDuration::from_hours(2);
const ITS_BRANCH: &str = "wf/github-acme-paper-812";
const START_ANEW: &str = "Start new work from origin/main";

fn at(minute: i64) -> jiff::Timestamp {
    after(jiff::SignedDuration::from_mins(minute))
}

fn issue(number: u64) -> Outside {
    let key = format!("github:acme/paper#{number}");
    Outside::new(&key, "Fold the map", "issue")
}

impl World {
    fn store(&self) -> Store {
        Store::open(&self.at("state.db"), uuid::Uuid::from_u128(1)).unwrap()
    }

    fn on(&self, branch: &str) {
        self.git("work", &["checkout", "-q", "-B", branch, "origin/main"]);
    }

    fn told_of_its_work(&self) -> String {
        let database = Some(self.at("state.db")).filter(|file| file.exists());
        let start = self
            .start("work", after(FOUR_MINUTES), LONG)
            .knowing_the_units_in(database, AskingSession::default());
        let StartText { text, left_out } = ask(&[WORK], &start, LONG).text(600);
        assert!(left_out.is_empty(), "{left_out:?}");
        text
    }
}

fn claimed(store: &mut Store, number: u64) -> Claim {
    Tracker::new(store)
        .claim_outside("lane-3", LEASE, at(0), &[issue(number)])
        .unwrap()
        .unwrap()
}

fn handed_off(store: &mut Store, claim: &Claim) -> tracker::CandidateId {
    let handed = HandOff {
        commit: String::from("c1"),
        base: String::from("b1"),
        checked: serde_json::json!({"commit": "c1", "checks": []}),
        checks: serde_json::json!([]),
        scope: None,
    };
    let (_, candidate) = Tracker::new(store)
        .hand_off(claim.unit.id, claim.attempt, &handed, at(1))
        .unwrap();
    candidate
}

fn landed(store: &mut Store, claim: &Claim) {
    let candidate = handed_off(store, claim);
    let mut tracker = Tracker::new(store);
    tracker
        .take(at(2), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker
        .land(claim.unit.id, candidate, "abc123", at(3))
        .unwrap();
}

#[test]
fn a_units_branch_is_told_with_the_unit_its_title_and_its_state_until_it_landed() {
    let world = World::new();
    let mut store = world.store();
    let claim = claimed(&mut store, 812);
    world.on(ITS_BRANCH);
    let belongs = format!(
        "This branch belongs to issue #812 \"Fold the map\" (unit {}): ",
        claim.unit.id
    );
    let is_told = |state: &str| {
        let told = world.told_of_its_work();
        assert!(told.starts_with(&format!("{belongs}{state}")), "{told}");
        assert_eq!(told.contains(START_ANEW), state == "landed at ", "{told}");
    };
    is_told("lane 3 has worked on it since ");
    let candidate = handed_off(&mut store, &claim);
    is_told("its change is ready and has waited to land since ");
    Tracker::new(&mut store)
        .take(at(2), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    is_told("its change has been landing since ");
    Tracker::new(&mut store)
        .land(claim.unit.id, candidate, "abc123", at(3))
        .unwrap();
    is_told("landed at ");
}

#[test]
fn a_queued_a_parked_and_a_dropped_unit_with_no_issue_are_told_by_their_own_number() {
    let world = World::new();
    let mut store = world.store();
    let UnitId(id) = Tracker::new(&mut store)
        .add("Oil the hinge", "", "chore", at(0))
        .unwrap();
    let branch = tracker::branch_of(store.sql().unwrap(), UnitId(id)).unwrap();
    world.on(&branch);
    let is_told = |state: &str| {
        let told = world.told_of_its_work();
        let expected = format!("This branch belongs to unit {id} \"Oil the hinge\": {state}");
        assert!(told.starts_with(&expected), "{told}");
    };
    is_told("queued, and no lane works on it now.");
    Tracker::new(&mut store)
        .park(UnitId(id), "not now", at(1))
        .unwrap();
    is_told("set aside since ");
    Tracker::new(&mut store)
        .drop_unit(UnitId(id), "not wanted", at(2))
        .unwrap();
    is_told("dropped at ");
}

#[test]
fn a_number_in_a_name_counts_only_when_it_matches_one_unit_and_is_told_as_read_from_the_name() {
    let world = World::new();
    let mut store = world.store();
    let unit = claimed(&mut store, 812).unit.id;
    for name in [
        "812",
        "fix-812",
        "2-columns-812",
        "someone/release-2026-812x/812",
    ] {
        world.on(name);
        let expected = format!(
            "Read from the 812 in its name, this branch may be for issue #812 \"Fold the map\" (unit {unit}): lane 3 has worked on it since "
        );
        let told = world.told_of_its_work();
        assert!(told.starts_with(&expected), "{name}: {told}");
        assert!(!told.contains(START_ANEW), "{name}: {told}");
    }
    world.on(&format!("retry-unit-{unit}"));
    let told = world.told_of_its_work();
    let expected =
        format!("Read from the unit {unit} in its name, this branch may be for issue #812");
    assert!(told.starts_with(&expected), "{told}");

    for number in [8, 12, 25, 2026] {
        claimed(&mut store, number);
    }
    let of_another_store = tracker::branch_in_store("0a1b2c", UnitId(812));
    for name in [
        &of_another_store,
        "release-2026",
        "fix-utf8",
        "fix-7",
        "v-8.12",
        "log-2026-12-25",
        "fix-8-and-812",
        "feature",
    ] {
        world.on(name);
        assert_eq!(world.told_of_its_work(), "", "{name}");
    }
}

#[test]
fn a_branch_named_for_a_unit_that_landed_is_told_where_new_work_starts() {
    let world = World::new();
    let mut store = world.store();
    let claim = claimed(&mut store, 812);
    landed(&mut store, &claim);
    world.on("fix-812");
    let told = world.told_of_its_work();
    assert!(told.starts_with("Read from the 812 in its name"), "{told}");
    assert!(told.contains("landed at "), "{told}");
    assert!(told.ends_with(&format!("{START_ANEW}.")), "{told}");
}

#[test]
fn a_branch_with_no_unit_is_called_merged_only_when_git_shows_its_tip_in_the_default_branch() {
    const MERGED: &str = "Git shows this branch's tip in origin/main, so it was merged. Start new work from origin/main.";
    let world = World::new();
    world.on("feature");
    assert_eq!(world.told_of_its_work(), "", "no commit of its own yet");
    world.commits("work", "own.txt", "mine");
    assert_eq!(world.told_of_its_work(), "", "not merged");

    world.git("work", &["push", "-q", "origin", "feature"]);
    world.origin_moves("one");
    world.git("seed", &["fetch", "-q", "origin"]);
    world.git("seed", &["merge", "-q", "--squash", "origin/feature"]);
    world.git("seed", &["commit", "-q", "-m", "Say mine"]);
    world.git("seed", &["push", "-q", "origin", "main"]);
    world.git("work", &["fetch", "-q"]);
    assert_eq!(world.told_of_its_work(), "", "git shows no squashed merge");

    world.git(
        "seed",
        &["merge", "-q", "--no-ff", "--no-edit", "origin/feature"],
    );
    world.git("seed", &["push", "-q", "origin", "main"]);
    assert_eq!(world.told_of_its_work(), "", "not fetched");
    world.git("work", &["fetch", "-q"]);
    assert_eq!(world.told_of_its_work(), MERGED);

    world.on("forwarded");
    world.commits("work", "own.txt", "more");
    world.git("work", &["push", "-q", "origin", "forwarded:main"]);
    assert_eq!(world.told_of_its_work(), MERGED);

    world.on("fresh");
    assert_eq!(world.told_of_its_work(), "", "level with origin/main");
    world.git("seed", &["pull", "-q", "--ff-only", "origin", "main"]);
    world.origin_moves("two");
    world.git("work", &["fetch", "-q"]);
    assert_eq!(
        world.told_of_its_work(),
        "",
        "behind, and never committed to"
    );
}

#[test]
fn the_default_branch_and_a_detached_head_belong_to_nothing() {
    let world = World::new();
    assert_eq!(world.told_of_its_work(), "");
    world.git("work", &["checkout", "-q", "--detach"]);
    assert_eq!(world.told_of_its_work(), "");
}

#[test]
fn the_numbers_of_a_name_leave_out_those_inside_words_versions_and_dates() {
    assert_eq!(
        numbers_in("fix-812/then_unit-7"),
        [Number::OfAnIssue(812), Number::OfAUnit(7)]
    );
    for name in [
        "utf8",
        "Release/3",
        "v1.2",
        "1.2.3",
        "2026-12-25",
        "0",
        "wf/a-1",
    ] {
        assert_eq!(numbers_in(name), [], "{name}");
    }
}
