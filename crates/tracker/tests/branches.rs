#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use store::{BRANCH_TAG_BYTES, Store};
use tracker::{
    AddUnitInput, Claim, NewUnit, Outside, Tracker, Wait, branch_from_key, branch_of,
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
fn a_unit_keeps_the_branch_name_it_was_added_with() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_at(&dir, "state.db");
    let id = Tracker::new(&mut store)
        .add("Plain", "", "unit", at(0))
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
