use rusqlite::{Connection, TransactionBehavior};

use crate::Error;

pub const VERSION: i64 = 1;

const VERSION_1: &str = "
CREATE TABLE task (
  id INTEGER PRIMARY KEY,
  title TEXT NOT NULL CHECK (length(title) > 0),
  body TEXT NOT NULL DEFAULT '',
  state TEXT NOT NULL CHECK (state IN ('queued','claimed','done','stuck','dropped')),
  attempt INTEGER NOT NULL DEFAULT 0,
  holder TEXT,
  lease_until INTEGER,
  created_at INTEGER NOT NULL,
  CHECK ((state = 'claimed') = (holder IS NOT NULL)),
  CHECK ((state = 'claimed') = (lease_until IS NOT NULL))
) STRICT;
CREATE TABLE task_transition (
  id INTEGER PRIMARY KEY,
  task INTEGER NOT NULL REFERENCES task(id),
  at INTEGER NOT NULL,
  from_state TEXT NOT NULL,
  event TEXT NOT NULL,
  to_state TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  actor TEXT NOT NULL,
  note TEXT NOT NULL DEFAULT ''
) STRICT;
PRAGMA user_version = 1;
";

pub fn migrate(conn: &mut Connection) -> Result<(), Error> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match found {
        0 => tx.execute_batch(VERSION_1)?,
        VERSION => {}
        found if found > VERSION => {
            return Err(Error::SchemaTooNew {
                found,
                supported: VERSION,
            });
        }
        found => return Err(Error::SchemaUnknown { found }),
    }
    tx.commit()?;
    Ok(())
}
