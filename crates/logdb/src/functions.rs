use std::str::FromStr;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use rusqlite::functions::{Context, FunctionFlags};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Error};

use crate::tables::{Database, TimeUnit};
use crate::unprepared::databases_read;

const SMALLEST_IN_MICROS: u64 = 100_000_000_000_000;
const ALWAYS_THE_SAME: FunctionFlags =
    FunctionFlags::SQLITE_UTF8.union(FunctionFlags::SQLITE_DETERMINISTIC);

pub fn add_local_time(conn: &Connection) -> Result<(), Error> {
    conn.create_scalar_function("local_time", 1, ALWAYS_THE_SAME, |given| {
        match given.get_raw(0) {
            ValueRef::Null => Ok(None),
            ValueRef::Integer(at) => local_time(at).map(Some).map_err(refused),
            other => Err(refused(format!(
                "local_time takes a time column, such as local_time(at), not a value of type {}",
                other.data_type()
            ))),
        }
    })
}

pub fn add_ago(conn: &Connection, now_micros: i64, sql: &str) -> Result<(), Error> {
    if !sql.to_lowercase().contains("ago") {
        return Ok(());
    }
    let unit_read = match databases_read(conn, sql)?[..] {
        [Database::Log] => Some(TimeUnit::Micros),
        [Database::State] => Some(TimeUnit::Millis),
        _ => None,
    };
    conn.create_scalar_function("ago", -1, ALWAYS_THE_SAME, move |given| {
        ago(given, now_micros, unit_read).map_err(refused)
    })
}

fn refused(why: String) -> Error {
    Error::UserFunctionError(why.into())
}

fn local_time(at: i64) -> Result<String, String> {
    let moment = if at.unsigned_abs() >= SMALLEST_IN_MICROS {
        Timestamp::from_microsecond(at)
    } else {
        Timestamp::from_millisecond(at)
    };
    moment
        .map(|moment| {
            moment
                .to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .map_err(|error| format!("local_time cannot read {at} as a time: {error}"))
}

fn ago(given: &Context<'_>, now_micros: i64, unit_read: Option<TimeUnit>) -> Result<i64, String> {
    const TAKES: &str = "ago takes text such as ago('2h'), and the unit when needed: ago('2h', 'us') in microseconds for the log, ago('2h', 'ms') in milliseconds for the state";
    let text = |at: usize| given.get_raw(at).as_str().map_err(|_| String::from(TAKES));
    let unit = match given.len() {
        1 => unit_read.ok_or_else(|| {
            format!("the query reads tables of both databases or of none, so ago needs the unit. {TAKES}")
        })?,
        2 => match text(1)? {
            "us" => TimeUnit::Micros,
            "ms" => TimeUnit::Millis,
            _ => return Err(String::from(TAKES)),
        },
        _ => return Err(String::from(TAKES)),
    };
    let long = duration(text(0)?)?;
    let then = i64::try_from(long.as_micros())
        .ok()
        .and_then(|long| now_micros.checked_sub(long))
        .ok_or_else(|| format!("ago cannot go back {long}"))?;
    Ok(match unit {
        TimeUnit::Millis => then.div_euclid(1000),
        _ => then,
    })
}

fn duration(text: &str) -> Result<SignedDuration, String> {
    let days = text
        .strip_suffix('d')
        .and_then(|days| days.trim().parse::<u32>().ok())
        .map(|days| SignedDuration::from_hours(i64::from(days) * 24));
    days.map_or_else(
        || {
            SignedDuration::from_str(text).map_err(|error| {
                format!(
                    "ago cannot read {text:?} as a duration such as 90s, 30m, 2h or 7d: {error}"
                )
            })
        },
        Ok,
    )
}
