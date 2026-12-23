use std::path::{Path, PathBuf};

use rusqlite::Connection;
use uuid::Uuid;

use crate::schema::create_as_of;
use crate::{Carry, Error, Store};

const OLDER: &str = "run_stack_lander";

struct Pair {
    dir: tempfile::TempDir,
}

fn open(path: &Path) -> Result<Store, Error> {
    Store::open(path, Uuid::from_u128(7))
}

fn read<T: rusqlite::types::FromSql>(path: &Path, sql: &str) -> T {
    Connection::open(path)
        .unwrap()
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

fn write(path: &Path, sql: &str) {
    Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

fn unit(id: i64, title: &str) -> String {
    format!(
        "INSERT INTO unit (id, title, state, created_at) VALUES ({id}, '{title}', 'queued', 0);"
    )
}

impl Pair {
    fn kept_at_an_older_schema() -> Pair {
        let dir = tempfile::tempdir().unwrap();
        let pair = Pair { dir };
        create_as_of(&pair.kept(), Uuid::from_u128(7), OLDER).unwrap();
        write(&pair.kept(), &unit(1, "from before"));
        std::fs::copy(pair.kept(), pair.live()).unwrap();
        drop(open(&pair.live()).unwrap());
        pair
    }

    fn kept(&self) -> PathBuf {
        self.dir.path().join("kept-state.db")
    }

    fn live(&self) -> PathBuf {
        self.dir.path().join("state.db")
    }

    fn work(&self) -> PathBuf {
        let work = self.dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        work
    }

    fn carry(&self) -> Carry {
        Carry::onto_a_copy(&self.kept(), &self.live(), &self.work()).unwrap()
    }
}

#[test]
fn rows_written_since_are_carried_into_the_older_schema_and_a_table_it_lacks_is_left_behind() {
    let pair = Pair::kept_at_an_older_schema();
    write(
        &pair.live(),
        &format!(
            "{} UPDATE unit SET priority = 5 WHERE id = 1;",
            unit(2, "filed since")
        ),
    );
    let mut carry = pair.carry();
    assert_eq!(carry.units_changed().unwrap(), [1, 2]);
    carry.carry().unwrap();
    let ready = carry.finish().unwrap();
    assert_eq!(
        read::<String>(
            &ready,
            "SELECT group_concat(title || priority) FROM (SELECT * FROM unit ORDER BY id)"
        ),
        "from before5,filed since0"
    );
    let version = "SELECT user_version FROM pragma_user_version";
    assert_eq!(
        read::<i64>(&ready, version),
        read::<i64>(&pair.kept(), version)
    );
    let made = "SELECT count(*) FROM sqlite_schema WHERE name = 'flaky_test'";
    assert_eq!(read::<i64>(&ready, made), 0);
    let triggers = "SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'";
    assert_eq!(
        read::<i64>(&ready, triggers),
        read::<i64>(&pair.kept(), triggers)
    );
}

#[test]
fn a_store_nothing_was_written_to_since_changes_no_unit() {
    let carry = Pair::kept_at_an_older_schema().carry();
    assert!(carry.units_changed().unwrap().is_empty());
}

#[test]
fn a_shut_store_opens_for_no_one_until_it_is_opened_again() {
    let pair = Pair::kept_at_an_older_schema();
    let live = open(&pair.live()).unwrap();
    crate::shut(&pair.live()).unwrap();
    assert!(live.moved().unwrap().is_some_and(|moved| moved.found < 0));
    let refused = open(&pair.live()).map(drop).unwrap_err();
    assert!(matches!(refused, Error::MovingBack), "{refused}");
    assert!(refused.to_string().contains("run up --back again"));
    assert!(crate::find(&pair.live()).unwrap().shut);
    crate::shut(&pair.live()).unwrap();
    crate::open_again(&pair.live()).unwrap();
    assert!(!crate::find(&pair.live()).unwrap().shut);
    open(&pair.live()).unwrap();
}

#[test]
fn only_a_shut_store_that_no_one_reads_is_replaced_and_what_it_held_is_in_the_copy_set_aside() {
    let pair = Pair::kept_at_an_older_schema();
    write(&pair.live(), &unit(2, "filed since"));
    let ready = pair.work().join("ready.db");
    std::fs::copy(pair.kept(), &ready).unwrap();
    let refused = crate::swap_in(&ready, &pair.live()).unwrap_err();
    assert!(matches!(refused, Error::SwapOfAnOpenStore), "{refused}");

    crate::shut(&pair.live()).unwrap();
    let aside = pair.dir.path().join("aside.db");
    crate::set_aside(&pair.live(), &aside).unwrap();
    crate::swap_in(&ready, &pair.live()).unwrap();
    let units = "SELECT count(*) FROM unit";
    assert_eq!(read::<i64>(&pair.live(), units), 1);
    assert_eq!(read::<i64>(&aside, units), 2);
    open(&aside).unwrap();
}
