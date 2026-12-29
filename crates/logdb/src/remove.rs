use std::path::Path;

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::{Error, left_out, schema};

const MARK: &str = "application_id";
pub const STILL_TO_BE_WRITTEN_ANEW: i64 = 0x7766_6c67;
const WRITTEN_ANEW: i64 = 0;

pub fn remove(log: &Path, events: &[i64]) -> Result<(), Error> {
    rewrite(log, |tx| {
        let mut delete = tx.prepare("DELETE FROM event WHERE id = ?1")?;
        for event in events {
            delete.execute([event])?;
        }
        left_out::forget_the_ids_of_removed_events(tx)?;
        Ok(!events.is_empty())
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Row {
    Event(i64),
    Span(i64),
}

pub fn cut(log: &Path, fields_of_rows: &[(Row, &[&str])]) -> Result<(), Error> {
    rewrite(log, |tx| {
        let mut of_event =
            tx.prepare("UPDATE event SET fields = json_remove(fields, ?2) WHERE id = ?1")?;
        let mut of_span =
            tx.prepare("UPDATE span SET fields = json_remove(fields, ?2) WHERE id = ?1")?;
        for (row, fields) in fields_of_rows {
            let (cut, id) = match row {
                Row::Event(id) => (&mut of_event, id),
                Row::Span(id) => (&mut of_span, id),
            };
            for field in *fields {
                cut.execute((id, format!("$.\"{field}\"")))?;
            }
        }
        Ok(!fields_of_rows.is_empty())
    })
}

fn rewrite(
    log: &Path,
    change: impl FnOnce(&Transaction<'_>) -> Result<bool, Error>,
) -> Result<(), Error> {
    let mut conn = schema::open(log)?;
    conn.pragma_update(None, "secure_delete", true)?;
    commit(&mut conn, change)?;
    let shrunk = write_anew_if_marked(&conn);
    empty_the_write_ahead_file(&conn)?;
    shrunk
}

fn commit(
    conn: &mut Connection,
    change: impl FnOnce(&Transaction<'_>) -> Result<bool, Error>,
) -> Result<(), Error> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if change(&tx)? {
        tx.pragma_update(None, MARK, STILL_TO_BE_WRITTEN_ANEW)?;
    }
    Ok(tx.commit()?)
}

fn write_anew_if_marked(conn: &Connection) -> Result<(), Error> {
    let of_file = |name: &str| conn.pragma_query_value(None, name, |row| row.get::<_, i64>(0));
    if of_file(MARK)? == STILL_TO_BE_WRITTEN_ANEW || of_file("freelist_count")? > 0 {
        conn.execute_batch("VACUUM")?;
        conn.pragma_update(None, MARK, WRITTEN_ANEW)?;
    }
    Ok(())
}

pub fn write_back(log: &Path) -> Result<(), Error> {
    empty_the_write_ahead_file(&schema::writer(log, OpenFlags::SQLITE_OPEN_READ_WRITE)?)
}

fn empty_the_write_ahead_file(conn: &Connection) -> Result<(), Error> {
    let busy: bool = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy {
        return Err(Error::StillRead);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{MARK, WRITTEN_ANEW, commit, remove};
    use crate::schema;

    #[test]
    fn a_removal_cut_off_before_the_file_was_written_anew_is_finished_by_the_next() {
        let folder = tempfile::tempdir().unwrap();
        let log = folder.path().join("log.db");
        let holds = |word: &str| {
            let held = std::fs::read(&log).unwrap();
            held.windows(word.len()).any(|part| part == word.as_bytes())
        };
        let mut conn = schema::open(&log).unwrap();
        for word in ["xylophone", "marmalade"] {
            conn.execute(
                "INSERT INTO event (at, level, target, name, invocation, fields) VALUES (1, 'INFO', 't', 'n', 'i', ?1)",
                [word],
            )
            .unwrap();
        }
        commit(&mut conn, |tx| {
            tx.execute("DELETE FROM event WHERE fields = 'xylophone'", [])?;
            Ok(true)
        })
        .unwrap();
        drop(conn);
        assert!(holds("xylophone"), "only the rows are gone");

        remove(&log, &[]).unwrap();

        assert!(!holds("xylophone"));
        assert!(holds("marmalade"));
        let conn = schema::open(&log).unwrap();
        let mark: i64 = conn
            .pragma_query_value(None, MARK, |row| row.get(0))
            .unwrap();
        assert_eq!(mark, WRITTEN_ANEW, "the next call has nothing to finish");
    }
}
