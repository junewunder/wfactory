#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use store::{BRANCH_TAG_BYTES, Store};
use tracker::{
    AddUnitInput, Claim, Ensured, NewUnit, Outside, Tracker, Wait, branch_from_key, branch_of,
    branch_owners, branch_tag, file_child,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_mins(30);

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

fn store_at(dir: &tempfile::TempDir, name: &str) -> Store {
    Store::open(&dir.path().join(name), Uuid::from_u128(1)).unwrap()
}

fn claimed(outcome: Result<Claim, Wait>) -> Claim {
    match outcome {
        Ok(claim) => claim,
        Err(wait) => panic!("expected a claim, got {wait}"),
    }
}

fn issue(number: u64) -> Outside {
    Outside {
        payload: Some(json!({ "repo": "OWNER/REPO", "number": number })),
        ..Outside::new(
            &format!("github:OWNER/REPO#{number}"),
            &format!("issue {number}"),
            "issue",
        )
    }
}

#[test]
fn a_store_unit_is_named_by_the_store_tag_and_its_number() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_at(&dir, "state.db");
    let tag = branch_tag(store.sql().unwrap()).unwrap();
    assert_eq!(tag.len(), usize::try_from(BRANCH_TAG_BYTES * 2).unwrap());
    assert!(tag.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let id = Tracker::new(&mut store)
        .add("Plain", "", "unit", at(0))
        .unwrap();
    assert_eq!(
        branch_of(store.sql().unwrap(), id).unwrap(),
        format!("wf/unit-{tag}-{id}")
    );
    let other = store_at(&dir, "other.db");
    assert_ne!(branch_tag(other.sql().unwrap()).unwrap(), tag);
}

#[test]
fn only_a_key_claim_outside_holds_names_a_branch() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_at(&dir, "state.db");
    let tag = branch_tag(store.sql().unwrap()).unwrap();
    let claim = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(0), &[issue(12)])
            .unwrap(),
    );
    assert_eq!(
        branch_of(store.sql().unwrap(), claim.unit.id).unwrap(),
        "wf/github-owner-repo-12"
    );
    let child = file_child(
        store.sql().unwrap(),
        claim.unit.id,
        &AddUnitInput {
            key: String::from("github:OWNER/REPO#12"),
            title: String::from("Child"),
            body: String::new(),
            kind: String::from("unit"),
            payload: json!(null),
            needs: Vec::new(),
            starts_from: None,
            labels: Vec::new(),
            priority: 0,
        },
        at(1),
    )
    .unwrap()
    .unit;
    assert_eq!(
        branch_of(store.sql().unwrap(), child).unwrap(),
        format!("wf/unit-{tag}-{child}")
    );
    let ensured = match Tracker::new(&mut store)
        .ensure(
            "nightly",
            &NewUnit {
                title: "Ensured",
                kind: "unit",
                ..NewUnit::default()
            },
            at(2),
        )
        .unwrap()
    {
        tracker::Ensured::Added(id) => id,
        tracker::Ensured::Exists(unit) => panic!("expected a new unit, got {}", unit.id),
    };
    assert_eq!(
        branch_of(store.sql().unwrap(), ensured).unwrap(),
        format!("wf/unit-{tag}-{ensured}")
    );
}

#[test]
fn a_key_taken_again_after_a_drop_names_the_same_branch_and_the_newest_unit_owns_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_at(&dir, "state.db");
    let first = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(0), &[issue(3)])
            .unwrap(),
    );
    Tracker::new(&mut store)
        .lose(
            first.unit.id,
            first.attempt,
            "another machine holds it",
            at(1),
        )
        .unwrap();
    let second = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(2), &[issue(3)])
            .unwrap(),
    );
    assert_ne!(first.unit.id, second.unit.id);
    let name = branch_of(store.sql().unwrap(), second.unit.id).unwrap();
    assert_eq!(
        branch_of(store.sql().unwrap(), first.unit.id).unwrap(),
        name
    );
    assert_eq!(
        branch_owners(store.sql().unwrap()).unwrap().get(&name),
        Some(&second.unit.id)
    );
}

#[test]
fn a_unit_keeps_the_branch_name_it_was_claimed_under() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_at(&dir, "state.db");
    let id = Tracker::new(&mut store)
        .add("Plain", "", "unit", at(0))
        .unwrap();
    let claim = claimed(
        Tracker::new(&mut store)
            .claim("lane-1", TTL, at(1))
            .unwrap(),
    );
    assert_eq!(claim.unit.id, id);
    assert!(!Tracker::new(&mut store).name_by_key(id).unwrap());
    Tracker::new(&mut store)
        .release(id, claim.attempt, "handed back", at(2))
        .unwrap();
    let refused = store
        .sql()
        .unwrap()
        .execute(
            "UPDATE branch SET name = 'wf/other' WHERE unit = ?1",
            [id.0],
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains("keeps the branch name"), "{refused}");
}

const ISSUE_UNIT: NewUnit<'static> = NewUnit {
    title: "Issue",
    kind: "issue",
    body: "",
    needs: &[],
    starts_from: None,
    payload: None,
    labels: &[],
    priority: 0,
};

#[test]
fn a_unit_ensured_for_an_outside_key_is_named_by_the_key_and_a_generic_key_by_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_at(&dir, "state.db");
    let tag = branch_tag(store.sql().unwrap()).unwrap();
    let mut tracker = Tracker::new(&mut store);
    let outside = tracker
        .ensure_outside("github:OWNER/REPO#7", &ISSUE_UNIT, at(0))
        .unwrap()
        .id();
    let again = tracker
        .ensure_outside("github:OWNER/REPO#7", &ISSUE_UNIT, at(1))
        .unwrap();
    assert!(matches!(again, tracker::Ensured::Exists(_)), "{again:?}");
    let generic = tracker.ensure("nightly", &ISSUE_UNIT, at(2)).unwrap().id();
    assert_eq!(
        branch_of(store.sql().unwrap(), outside).unwrap(),
        "wf/github-owner-repo-7"
    );
    assert_eq!(
        branch_of(store.sql().unwrap(), generic).unwrap(),
        format!("wf/unit-{tag}-{generic}")
    );
}

#[test]
fn an_unclaimed_unit_named_by_the_store_is_named_by_its_key_on_the_next_import_and_a_claimed_one_keeps_its_name()
 {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_at(&dir, "state.db");
    let tag = branch_tag(store.sql().unwrap()).unwrap();
    let mut tracker = Tracker::new(&mut store);
    let never_claimed = tracker
        .ensure("github:OWNER/REPO#8", &ISSUE_UNIT, at(0))
        .unwrap()
        .id();
    let handed_back = tracker
        .ensure("github:OWNER/REPO#9", &ISSUE_UNIT, at(0))
        .unwrap()
        .id();
    let claim = tracker
        .take_unit(handed_back, "lane-1", TTL, at(1))
        .unwrap()
        .unwrap();
    tracker
        .release(
            handed_back,
            claim.attempt,
            "saved work on its branch",
            at(2),
        )
        .unwrap();
    let renamed = tracker
        .ensure_outside("github:OWNER/REPO#8", &ISSUE_UNIT, at(3))
        .unwrap();
    assert_eq!(renamed.id(), never_claimed);
    assert!(!tracker.name_by_key(handed_back).unwrap());
    assert_eq!(
        branch_of(store.sql().unwrap(), never_claimed).unwrap(),
        "wf/github-owner-repo-8"
    );
    assert_eq!(
        branch_of(store.sql().unwrap(), handed_back).unwrap(),
        format!("wf/unit-{tag}-{handed_back}"),
        "a unit once claimed keeps the name its saved work is under"
    );
}

#[test]
fn every_key_names_a_branch_git_accepts() {
    let keys = [
        "github:OWNER/REPO#12",
        "-leading",
        "trailing-",
        ".dot",
        "dot.",
        "a..b",
        "x.lock",
        "x.lock.lock",
        "a/.lock/b",
        "@{upstream}",
        "@",
        "~^:?*[\\",
        "  spaced  out  ",
        "émoji 🎉 key",
        "###",
        "unit-5",
        "a/b/c#1",
        "/",
        ".",
        "-",
    ];
    for key in keys {
        let name = branch_from_key(key);
        let checked = std::process::Command::new("git")
            .args(["check-ref-format", "--branch", &name])
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "{key:?} named {name:?}, which git refuses"
        );
        let rest = name.strip_prefix("wf/").unwrap();
        assert!(!rest.is_empty(), "{key:?}");
        assert!(!rest.contains('/'), "{key:?} named {name:?}");
        for end in ['-', '.'] {
            assert!(
                !rest.starts_with(end) && !rest.ends_with(end),
                "{key:?} named {name:?}"
            );
        }
        assert!(!rest.contains(".."), "{key:?} named {name:?}");
        assert!(!rest.ends_with(".lock"), "{key:?} named {name:?}");
        assert!(!rest.starts_with("unit-"), "{key:?} named {name:?}");
    }
}

#[test]
fn keys_spelled_in_another_case_name_one_branch() {
    assert_eq!(
        branch_from_key("github:Owner/Repo#3"),
        branch_from_key("github:owner/repo#3")
    );
    assert_eq!(
        branch_from_key("github:Owner/Repo#3"),
        "wf/github-owner-repo-3"
    );
}

#[test]
fn only_one_unit_under_a_prefix_is_open_at_a_time_whatever_the_rest_of_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker.ensure("move", &ISSUE_UNIT, at(0)).unwrap();
    assert_eq!(tracker.open_under_prefix("move/").unwrap(), None);
    let only_one = |tracker: &mut Tracker<'_>, rest: &str| {
        tracker
            .ensure_only_one("move/", rest, &ISSUE_UNIT, at(1))
            .unwrap()
    };
    let Ensured::Added(first) = only_one(&mut tracker, "a") else {
        panic!("nothing is open under the prefix");
    };
    for rest in ["a", "b"] {
        let Ensured::Exists(open) = only_one(&mut tracker, rest) else {
            panic!("{rest} was added beside unit {first}");
        };
        assert_eq!((open.id, open.key.as_deref()), (first, Some("move/a")));
    }
    tracker.drop_unit(first, "not wanted", at(2)).unwrap();
    assert!(matches!(
        only_one(&mut tracker, "b"),
        Ensured::Added(second) if second != first
    ));
}
