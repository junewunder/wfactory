use std::path::{Path, PathBuf};

use rusqlite::Connection;
use uuid::Uuid;

use super::{MovedFolder, NewIds, Written, restore_copy};
use crate::schema::{BRANCH_TAG_KEY, STORE_ID_KEY};
use crate::{Store, identify};

const OLD_ID: Uuid = Uuid::from_u128(7);
const NEW_ID: Uuid = Uuid::from_u128(8);
const SESSIONS: Uuid = Uuid::from_u128(9);

fn moved(folders: &[(&str, &str)]) -> Vec<MovedFolder> {
    folders
        .iter()
        .map(|(from, to)| MovedFolder {
            from: PathBuf::from(from),
            to: PathBuf::from(to),
        })
        .collect()
}

fn read<T: rusqlite::types::FromSql>(path: &Path, sql: &str) -> T {
    Connection::open(path)
        .unwrap()
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

fn triggers(path: &Path) -> String {
    read(
        path,
        "SELECT group_concat(sql, ';' ORDER BY name) FROM sqlite_schema WHERE type = 'trigger'",
    )
}

#[test]
fn a_folder_is_moved_where_it_is_named_whole_and_never_twice() {
    let written = Written::of(&moved(&[
        ("/old/toy", "/old/toy/inner"),
        ("/old/toy/.wf", "/state"),
    ]));
    for (was, becomes) in [
        ("/old/toy", Some("/old/toy/inner")),
        ("/old/toy/.wf/jobs/1.out", Some("/state/jobs/1.out")),
        (
            "see /old/toy/src and /old/toy.",
            Some("see /old/toy/inner/src and /old/toy/inner."),
        ),
        ("file:///old/toy/a", Some("file:///old/toy/inner/a")),
        ("/old/toy-2/src", None),
        ("/old/toy.git", None),
        ("/mnt/old/toy", None),
        ("~/old/toy", None),
    ] {
        assert_eq!(written.moved(was).as_deref(), becomes, "{was}");
    }
}

#[test]
fn a_folder_whose_name_json_escapes_is_moved_in_json_and_in_plain_text() {
    let written = Written::of(&moved(&[("/old", r#"/a "new" one"#), (r"/b\c", "/d")]));
    let json = serde_json::json!({ "dir": "/old/x", "other": r"/b\c/y" }).to_string();
    let read: serde_json::Value = serde_json::from_str(&written.moved(&json).unwrap()).unwrap();
    assert_eq!(read["dir"], r#"/a "new" one/x"#);
    assert_eq!(read["other"], "/d/y");
    assert_eq!(written.moved("/old/x").unwrap(), r#"/a "new" one/x"#);
}

#[test]
fn a_restored_copy_names_no_old_folder_and_keeps_every_rule_of_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let (backup, copy) = (dir.path().join("backup.db"), dir.path().join("copy.db"));
    drop(Store::open(&backup, OLD_ID).unwrap());
    Connection::open(&backup)
        .unwrap()
        .execute_batch(
            r#"INSERT INTO unit (id, title, state, created_at, payload)
                 VALUES (1, 'read /old/toy/a', 'queued', 0, '{"file":"/old/toy/b"}');
               INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at)
                 VALUES (1, 1, 1, 1, 'run', '{"dir":"/old/toy/.wf/work/unit-1-a1"}', 0);
               UPDATE effect SET result = '{"at":"/old/toy/.wf/x"}', ended_at = 1 WHERE id = 1;"#,
        )
        .unwrap();
    let ids = NewIds {
        store: Some(NEW_ID),
        sessions_from: SESSIONS,
    };
    let folders = moved(&[("/old/toy/.wf", "/new/toy/.wf"), ("/old/toy", "/new/toy")]);
    restore_copy(&backup, &copy, &folders, ids).unwrap();

    for (sql, expected) in [
        ("SELECT title FROM unit", "read /new/toy/a"),
        ("SELECT payload FROM unit", r#"{"file":"/new/toy/b"}"#),
        (
            "SELECT input FROM effect",
            r#"{"dir":"/new/toy/.wf/work/unit-1-a1"}"#,
        ),
        ("SELECT result FROM effect", r#"{"at":"/new/toy/.wf/x"}"#),
    ] {
        assert_eq!(read::<String>(&copy, sql), expected);
    }
    assert_eq!(triggers(&copy), triggers(&backup));
    let store = Store::open(&copy, Uuid::nil()).unwrap();
    assert_eq!((store.id(), store.sessions_from()), (NEW_ID, SESSIONS));
    let untouched = Store::open(&backup, Uuid::nil()).unwrap();
    assert_eq!(
        (untouched.id(), untouched.sessions_from()),
        (OLD_ID, OLD_ID)
    );
}

#[test]
fn a_copy_that_was_not_moved_keeps_its_id_and_still_names_new_branches_apart() {
    let dir = tempfile::tempdir().unwrap();
    let (backup, copy) = (dir.path().join("backup.db"), dir.path().join("copy.db"));
    drop(Store::open(&backup, OLD_ID).unwrap());
    let ids = NewIds {
        store: None,
        sessions_from: SESSIONS,
    };
    restore_copy(&backup, &copy, &[], ids).unwrap();
    assert_eq!(identify(&copy).unwrap().id, OLD_ID);
    let value = |path: &Path, key: &str| -> String {
        read(path, &format!("SELECT value FROM meta WHERE key = '{key}'"))
    };
    assert_ne!(value(&copy, BRANCH_TAG_KEY), value(&backup, BRANCH_TAG_KEY));
    assert_eq!(value(&copy, STORE_ID_KEY), value(&backup, STORE_ID_KEY));
}
