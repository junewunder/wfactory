use rusqlite::{Connection, OptionalExtension, params};
use store::Store;

use crate::Error;
use crate::news::LANDER_SEAT;

pub const SHARED_SCOPE: &str = "shared";

pub const SCOPE_SEATS_FROM: u32 = 1_000_000;
pub const STACK_LANDER_SEAT: u32 = SCOPE_SEATS_FROM - 1;

pub fn lander_holder(scope: Option<&str>) -> String {
    match scope {
        None | Some(SHARED_SCOPE) => String::from(crate::LANDER_ACTOR),
        Some(scope) => format!("{}.{scope}", crate::LANDER_ACTOR),
    }
}

fn seat_in(conn: &Connection, scope: &str) -> Result<Option<u32>, Error> {
    Ok(conn
        .query_row(
            "SELECT seat FROM scope_seat WHERE scope = ?1",
            params![scope],
            |row| row.get(0),
        )
        .optional()?)
}

pub struct ScopeSeats<'s> {
    store: &'s mut Store,
}

impl<'s> ScopeSeats<'s> {
    pub fn new(store: &'s mut Store) -> ScopeSeats<'s> {
        ScopeSeats { store }
    }

    pub fn seat_of(&mut self, scope: &str) -> Result<u32, Error> {
        if scope == SHARED_SCOPE {
            return Ok(LANDER_SEAT);
        }
        if let Some(seat) = seat_in(self.store.sql()?, scope)? {
            return Ok(seat);
        }
        let change = self.store.change()?;
        if let Some(seat) = seat_in(change.sql(), scope)? {
            return Ok(seat);
        }
        let given: u32 = change.sql().query_row(
            "SELECT coalesce(max(seat) + 1, ?1) FROM scope_seat",
            params![SCOPE_SEATS_FROM],
            |row| row.get(0),
        )?;
        change.sql().execute(
            "INSERT INTO scope_seat (scope, seat) VALUES (?1, ?2)",
            params![scope, given],
        )?;
        change.commit()?;
        tracing::info!(
            name: "scope.seat_given",
            scope,
            seat = given,
            "scope.seat_given"
        );
        Ok(given)
    }

    pub fn seat_in(&self, scope: &str) -> Result<Option<u32>, Error> {
        if scope == SHARED_SCOPE {
            return Ok(Some(LANDER_SEAT));
        }
        seat_in(self.store.sql()?, scope)
    }

    pub fn scope_of(&self, seat: u32) -> Result<Option<String>, Error> {
        if seat == LANDER_SEAT {
            return Ok(Some(String::from(SHARED_SCOPE)));
        }
        Ok(self
            .store
            .sql()?
            .query_row(
                "SELECT scope FROM scope_seat WHERE seat = ?1",
                params![seat],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn assigned(&self) -> Result<Vec<(String, u32)>, Error> {
        Ok(self
            .store
            .sql()?
            .prepare("SELECT scope, seat FROM scope_seat ORDER BY seat")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?)
    }
}
