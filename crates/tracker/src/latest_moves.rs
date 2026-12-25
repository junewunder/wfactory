use jiff::Timestamp;
use rusqlite::{Connection, params};

use crate::Error;

pub(crate) struct LatestMove {
    id: i64,
    pub(crate) subject: i64,
    at: i64,
    to: String,
    pub(crate) actor: String,
    pub(crate) note: String,
    pub(crate) detail: String,
}

impl LatestMove {
    pub(crate) fn unread(&self, column: &'static str, value: &str) -> Error {
        Error::Store(store::Error::Corrupt {
            table: "transition",
            id: self.id,
            column,
            value: value.to_owned(),
        })
    }

    pub(crate) fn at(&self) -> Result<Timestamp, Error> {
        Timestamp::from_millisecond(self.at).map_err(|_| self.unread("at", &self.at.to_string()))
    }

    pub(crate) fn state<M: machines::Machine + std::str::FromStr>(&self) -> Result<M, Error> {
        self.to
            .parse()
            .map_err(|_| self.unread("to_state", &self.to))
    }
}

pub(crate) fn latest_moves(conn: &Connection, machine: &str) -> Result<Vec<LatestMove>, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT id, subject, at, to_state, actor, note, detail FROM transition
             WHERE id IN (SELECT max(id) FROM transition WHERE machine = ?1 GROUP BY subject)
             ORDER BY id",
        )?
        .query_map(params![machine], |row| {
            Ok(LatestMove {
                id: row.get(0)?,
                subject: row.get(1)?,
                at: row.get(2)?,
                to: row.get(3)?,
                actor: row.get(4)?,
                note: row.get(5)?,
                detail: row.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

pub(crate) struct Told {
    pub(crate) subject: i64,
    pub(crate) at: i64,
    pub(crate) says: String,
}

pub(crate) fn told_and_not_over(
    conn: &Connection,
    machine: &str,
    (began, ended): (&str, &str),
    (after, upto): (i64, i64),
) -> Result<Vec<Told>, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT began.subject, began.at, began.note FROM transition AS began
             WHERE began.machine = ?1 AND began.event = ?2 AND began.id > ?3 AND began.id <= ?4
               AND NOT EXISTS (SELECT 1 FROM transition AS ended
                 WHERE ended.machine = ?1 AND ended.subject = began.subject
                   AND ended.event = ?5 AND ended.id > began.id)
             ORDER BY began.id",
        )?
        .query_map(params![machine, began, after, upto, ended], |row| {
            Ok(Told {
                subject: row.get(0)?,
                at: row.get(1)?,
                says: row.get(2)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}
