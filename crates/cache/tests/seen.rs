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

#[test]
fn why_pairs_an_unchanged_dependency_with_itself_even_among_dependencies_of_one_name() {
    let state = state_dir();
    let mut cache = Cache::open(state.path()).unwrap();
    let node = |cache: &Cache, value: &str| {
        cache
            .key("node")
            .unwrap()
            .value("v", value)
            .build()
            .unwrap()
    };
    let (a, b, c) = (node(&cache, "a"), node(&cache, "b"), node(&cache, "c"));
    let first = cache
        .key("walk")
        .unwrap()
        .depends_on(&a)
        .depends_on(&b)
        .build()
        .unwrap();
    let work = tempfile::tempdir().unwrap();
    let Entry::Miss(writer) = cache.entry(&first).unwrap() else {
        panic!("a miss");
    };
    writer.commit(work.path()).unwrap();
    let second = cache
        .key("walk")
        .unwrap()
        .depends_on(&b)
        .depends_on(&c)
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
    let why = cache::why(store.sql().unwrap(), "walk").unwrap().unwrap();
    let pairs: Vec<(String, String)> = why
        .changed
        .iter()
        .map(|changed| match changed {
            Changed::Differs { was, now } => (was.digest.clone(), now.digest.clone()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(pairs, [(a.hex().to_owned(), c.hex().to_owned())]);
}

#[test]
fn why_does_not_report_one_entry_copied_to_two_places_as_a_change() {
    let state = state_dir();
    let work = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(state.path()).unwrap();
    let dep = cache.key("dep").unwrap().value("v", "1").build().unwrap();
    let (here, there) = (work.path().join("here"), work.path().join("there"));
    for copy in [&here, &there] {
        std::fs::create_dir_all(copy).unwrap();
        cache
            .get_or_build(&dep, copy, |_, out| {
                std::fs::write(out.join("made"), "dep").map_err(|_| cache::Error::UnnamedKey)
            })
            .unwrap();
    }
    let out = work.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let first = cache
        .key("walk")
        .unwrap()
        .depends_on_copy(&here)
        .value("toolchain", "1.90")
        .build()
        .unwrap();
    let Entry::Miss(writer) = cache.entry(&first).unwrap() else {
        panic!("a miss");
    };
    writer.commit(&out).unwrap();
    let second = cache
        .key("walk")
        .unwrap()
        .depends_on_copy(&there)
        .value("toolchain", "1.91")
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
    let why = cache::why(store.sql().unwrap(), "walk").unwrap().unwrap();
    assert!(
        matches!(&why.changed[..], [Changed::Differs { now, .. }] if now.kind == InputKind::Value),
        "{:?}",
        why.changed
    );
}
