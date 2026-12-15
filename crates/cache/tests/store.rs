#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use cache::{
    Builder, Entries, EntryChange, Input, InputKind, Lock, ProcessWriter, Recorded, change_entry,
    entry_of, last_named, prune, record_inputs, state_of, writer_is_gone,
};
use jiff::{SignedDuration, Timestamp};
use machines::entry::State;
use store::Store;
use uuid::Uuid;

const ACTOR: &str = "test";

fn key(letter: char) -> String {
    letter.to_string().repeat(64)
}

fn store_in(dir: &Path) -> Store {
    Store::open(&dir.join("state.db"), Uuid::from_u128(1)).unwrap()
}

fn process(token: &str) -> Builder {
    Builder::Process(ProcessWriter {
        pid: std::process::id(),
        token: token.to_owned(),
    })
}

fn recorded(name: &str) -> Recorded {
    Recorded {
        name: name.to_owned(),
        fenced: false,
        inputs: vec![Input {
            kind: InputKind::Value,
            name: String::from("toolchain"),
            digest: String::from("d"),
            shown: Some(String::from("nightly")),
        }],
    }
}

fn change(store: &mut Store, key: &str, asked: EntryChange) -> Option<State> {
    change_at(store, key, asked, Timestamp::UNIX_EPOCH)
}

fn change_at(store: &mut Store, key: &str, asked: EntryChange, at: Timestamp) -> Option<State> {
    let mut change = store.change().unwrap();
    let to = change_entry(&mut change, key, asked, ACTOR, "", at).unwrap();
    change.commit().unwrap();
    to
}

#[test]
fn a_process_writer_holds_its_key_while_it_holds_the_lock_and_its_scratch_folder_goes_to_the_next_writer()
 {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_in(dir.path());
    let entries = Entries::of(dir.path());
    let key = key('a');
    let held = entries.hold_writing(&key, Lock::Exclusive).unwrap();
    let _reader = entries.lock(&key, Lock::Shared).unwrap();
    assert_eq!(
        change(
            &mut store,
            &key,
            EntryChange::Claim {
                by: process("first")
            }
        ),
        Some(State::Building)
    );
    let scratch = entries.scratch(&key);
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::write(scratch.join("group-1"), "done").unwrap();
    assert!(!writer_is_gone(&entries, &key).unwrap());
    assert_eq!(
        change(
            &mut store,
            &key,
            EntryChange::Claim {
                by: process("second")
            }
        ),
        None,
        "one writer per key"
    );
    drop(held);
    assert!(writer_is_gone(&entries, &key).unwrap());
    assert_eq!(
        change(
            &mut store,
            &key,
            EntryChange::BuilderLost {
                of: process("second")
            }
        ),
        None,
        "only the writer that holds the key is found gone"
    );
    assert_eq!(
        change(
            &mut store,
            &key,
            EntryChange::BuilderLost {
                of: process("first")
            }
        ),
        Some(State::Absent)
    );
    let _next = entries.hold_writing(&key, Lock::Exclusive).unwrap();
    assert_eq!(
        change(
            &mut store,
            &key,
            EntryChange::Claim {
                by: process("second")
            }
        ),
        Some(State::Building)
    );
    assert_eq!(
        std::fs::read_to_string(scratch.join("group-1")).unwrap(),
        "done"
    );
    assert_eq!(
        entry_of(store.sql().unwrap(), &key)
            .unwrap()
            .unwrap()
            .builder,
        Some(process("second"))
    );
    assert_eq!(
        change(
            &mut store,
            &key,
            EntryChange::Publish {
                by: process("second")
            }
        ),
        Some(State::Published)
    );
}

#[test]
fn a_step_and_a_process_are_different_writers_of_one_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_in(dir.path());
    let key = key('b');
    let effect: i64 = store
        .sql()
        .unwrap()
        .query_row(
            "INSERT INTO unit (title, state, created_at) VALUES ('u', 'queued', 0) RETURNING id",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let effect: i64 = store
        .sql()
        .unwrap()
        .query_row(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 0, 'build', '{}', 0) RETURNING id",
            [effect],
            |row| row.get(0),
        )
        .unwrap();
    change(
        &mut store,
        &key,
        EntryChange::Claim {
            by: Builder::Step(effect),
        },
    );
    assert_eq!(
        change(&mut store, &key, EntryChange::Publish { by: process("x") }),
        None
    );
    assert_eq!(
        change(
            &mut store,
            &key,
            EntryChange::Publish {
                by: Builder::Step(effect)
            }
        ),
        Some(State::Published)
    );
}

#[test]
fn an_entry_keeps_the_name_and_inputs_it_was_first_recorded_with_and_entries_are_found_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_in(dir.path());
    for (letter, name) in [('c', "summary"), ('d', "summary"), ('e', "report")] {
        let change = store.change().unwrap();
        record_inputs(&change, &key(letter), &recorded(name)).unwrap();
        record_inputs(&change, &key(letter), &recorded("another name")).unwrap();
        change.commit().unwrap();
    }
    assert_eq!(
        state_of(store.sql().unwrap(), &key('c')).unwrap(),
        State::Absent
    );
    let second = |seconds| Timestamp::from_second(seconds).unwrap();
    for (letter, at) in [('d', 1), ('c', 2)] {
        change_at(
            &mut store,
            &key(letter),
            EntryChange::Claim { by: process("w") },
            second(at),
        );
        change_at(
            &mut store,
            &key(letter),
            EntryChange::Publish { by: process("w") },
            second(at),
        );
    }
    let named = last_named(store.sql().unwrap(), "summary").unwrap();
    let keys: Vec<&str> = named.iter().map(|row| row.key.as_str()).collect();
    assert_eq!(
        keys,
        [key('c'), key('d')],
        "the key claimed last comes first, whatever its row's id"
    );
    let pruned = prune(
        &mut store,
        dir.path(),
        ACTOR,
        SignedDuration::from_secs(1),
        second(100),
    )
    .unwrap();
    assert_eq!(pruned.pruned, [key('c'), key('d')]);
    assert_eq!(
        change_at(
            &mut store,
            &key('d'),
            EntryChange::Claim {
                by: process("again")
            },
            second(200)
        ),
        Some(State::Building),
        "a pruned entry is claimed again under the name and inputs it keeps"
    );
    let named = last_named(store.sql().unwrap(), "summary").unwrap();
    let keys: Vec<&str> = named.iter().map(|row| row.key.as_str()).collect();
    assert_eq!(keys, [key('d'), key('c')]);
    assert_eq!(named[0].recorded, Some(recorded("summary")));
    assert_eq!(
        named[0].recorded.as_ref().unwrap().trust(),
        cache::Trust::PartlyStated
    );
}

#[test]
fn pruning_removes_an_abandoned_scratch_folder_and_keeps_one_held_or_written_lately() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store_in(dir.path());
    let entries = Entries::of(dir.path());
    let written = Timestamp::from_second(1_000_000_000).unwrap();
    for letter in ['f', 'g'] {
        let scratch = entries.scratch(&key(letter));
        std::fs::create_dir_all(scratch.join("deep")).unwrap();
        std::fs::write(scratch.join("deep/group"), "half").unwrap();
        for at in [scratch.join("deep/group"), scratch.join("deep"), scratch] {
            std::fs::File::open(&at)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
                .unwrap();
        }
    }
    let _held = entries.hold_writing(&key('g'), Lock::Exclusive).unwrap();
    let _reading_f = entries.lock(&key('f'), Lock::Shared).unwrap();
    let unused_for = SignedDuration::from_hours(24);
    let soon = written + SignedDuration::from_hours(2);
    let lately = prune(&mut store, dir.path(), ACTOR, unused_for, soon).unwrap();
    assert!(lately.scratch.is_empty(), "{lately:?}");
    let later = written + SignedDuration::from_hours(48);
    let pruned = prune(&mut store, dir.path(), ACTOR, unused_for, later).unwrap();
    assert_eq!(pruned.scratch, [key('f')]);
    assert!(!entries.scratch(&key('f')).exists());
    assert!(entries.scratch(&key('g')).join("deep/group").exists());
}
