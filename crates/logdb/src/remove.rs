use std::path::Path;

use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::{Error, schema};

pub fn remove(log: &Path, events: &[i64]) -> Result<(), Error> {
    rewrite(log, |tx| {
        let mut delete = tx.prepare("DELETE FROM event WHERE id = ?1")?;
        for event in events {
            delete.execute([event])?;
        }
        Ok(!events.is_empty())
    })
}

pub fn cut(log: &Path, fields_of_events: &[(i64, &[&str])]) -> Result<(), Error> {
    rewrite(log, |tx| {
        let mut cut =
            tx.prepare("UPDATE event SET fields = json_remove(fields, ?2) WHERE id = ?1")?;
        for (event, fields) in fields_of_events {
            for field in *fields {
                cut.execute((event, format!("$.\"{field}\"")))?;
            }
        }
        Ok(!fields_of_events.is_empty())
    })
}

fn rewrite(
    log: &Path,
    change: impl FnOnce(&Transaction<'_>) -> Result<bool, Error>,
) -> Result<(), Error> {
    let mut conn = schema::open(log)?;
    conn.pragma_update(None, "secure_delete", true)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let changed = change(&tx)?;
    tx.commit()?;
    let shrunk = write_anew_if(changed, &conn);
    empty_the_write_ahead_file(&conn)?;
    shrunk
}

fn write_anew_if(changed: bool, conn: &Connection) -> Result<(), Error> {
    let free: i64 = conn.pragma_query_value(None, "freelist_count", |row| row.get(0))?;
    if changed || free > 0 {
        conn.execute_batch("VACUUM")?;
    }
    Ok(())
}

fn empty_the_write_ahead_file(conn: &Connection) -> Result<(), Error> {
    let busy: bool = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy {
        return Err(Error::StillRead);
    }
    Ok(())
}
