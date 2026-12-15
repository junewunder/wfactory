#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use cache::{Cache, Changed, Entry, InputKind, Trust};
use machines::entry::State;
use store::Store;
use uuid::Uuid;

fn state_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    drop(Store::open(&dir.path().join(cache::STATE_DATABASE), Uuid::from_u128(1)).unwrap());
    dir
}

#[test]
fn why_names_each_input_that_differs_from_the_last_entry_of_the_name_and_those_added_or_dropped() {
    let state = state_dir();
    let work = tempfile::tempdir().unwrap();
    let source = work.path().join("lib.rs");
    std::fs::write(&source, "one").unwrap();
    let mut cache = Cache::open(state.path()).unwrap();
    let first = cache
        .key("summary")
        .unwrap()
        .file(&source)
        .value("toolchain", "1.90")
        .sees("/usr/bin/cc")
        .build()
        .unwrap();
    let out = work.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let Entry::Miss(writer) = cache.entry(&first).unwrap() else {
        panic!("a miss");
    };
    writer.commit(&out).unwrap();
    std::fs::write(&source, "two").unwrap();
    let second = cache
        .key("summary")
        .unwrap()
        .file(&source)
        .value("toolchain", "1.91")
        .value("profile", "release")
        .build()
        .unwrap();
    let Entry::Miss(_writer) = cache.entry(&second).unwrap() else {
        panic!("a miss");
    };
    let store = Store::open(
        &state.path().join(cache::STATE_DATABASE),
        Uuid::from_u128(2),
    )
    .unwrap();
    let why = cache::why(store.sql().unwrap(), "summary")
        .unwrap()
        .unwrap();
    assert_eq!(why.newest.key, second.hex());
    assert_eq!(why.newest.state, State::Building);
    assert_eq!(why.last_entry.as_ref().unwrap().key, first.hex());
    let shown: Vec<(&str, InputKind, &str)> = why
        .changed
        .iter()
        .map(|changed| match changed {
            Changed::Differs { now, .. } => ("differs", now.kind, now.name.as_str()),
            Changed::Added { now } => ("added", now.kind, now.name.as_str()),
            Changed::Dropped { was } => ("dropped", was.kind, was.name.as_str()),
        })
        .collect();
    let source_name = source.display().to_string();
    assert_eq!(
        shown,
        [
            ("differs", InputKind::Content, source_name.as_str()),
            ("differs", InputKind::Value, "toolchain"),
            ("added", InputKind::Value, "profile"),
            ("dropped", InputKind::Path, "/usr/bin/cc"),
        ]
    );
    assert!(
        cache::why(store.sql().unwrap(), "nothing")
            .unwrap()
            .is_none()
    );
    let listed = cache::entries_in(store.sql().unwrap(), Some(State::Published)).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].recorded.as_ref().unwrap().trust(),
        Trust::PartlyStated
    );
}
