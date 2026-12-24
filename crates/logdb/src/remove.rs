use std::path::Path;

use rusqlite::{Connection, TransactionBehavior};

use crate::{Error, schema};

pub fn remove(log: &Path, events: &[i64]) -> Result<(), Error> {
    let mut conn = schema::open(log)?;
    conn.pragma_update(None, "secure_delete", true)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    {
        let mut delete = tx.prepare("DELETE FROM event WHERE id = ?1")?;
        for event in events {
            delete.execute([event])?;
        }
    }
    tx.commit()?;
    let shrunk = give_back_free_pages(&conn);
    empty_the_write_ahead_file(&conn)?;
    shrunk
}

fn give_back_free_pages(conn: &Connection) -> Result<(), Error> {
    let free: i64 = conn.pragma_query_value(None, "freelist_count", |row| row.get(0))?;
    if free > 0 {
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
