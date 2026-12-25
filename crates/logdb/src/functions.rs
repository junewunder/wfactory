use std::ops::{Range, RangeFrom};
use std::str::FromStr;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use rusqlite::functions::{Context, FunctionFlags};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Error};

use crate::tables::TimeUnit;
use crate::unprepared::time_units_read;

const IN_MICROS: RangeFrom<i64> = 100_000_000_000_000..;
const IN_MILLIS: Range<i64> = 100_000_000_000..100_000_000_000_000;
const IN_MINUTES: Range<i64> = 10_000_000..100_000_000;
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

pub fn add_ago(conn: &Connection, now_micros: i64, sql: &str) -> Result<(), crate::Error> {
    if !sql.to_lowercase().contains("ago") {
        return Ok(());
    }
    let unit_read = match time_units_read(conn, sql)?[..] {
        [unit] => Some(unit),
        _ => None,
    };
    conn.create_scalar_function("ago", -1, ALWAYS_THE_SAME, move |given| {
        ago(given, now_micros, unit_read).map_err(refused)
    })?;
    Ok(())
}

fn refused(why: String) -> Error {
    Error::UserFunctionError(why.into())
}

fn local_time(at: i64) -> Result<String, String> {
    let moment = if IN_MICROS.contains(&at) {
        Timestamp::from_microsecond(at)
    } else if IN_MILLIS.contains(&at) || at == 0 {
        Timestamp::from_millisecond(at)
    } else if IN_MINUTES.contains(&at) {
        Timestamp::from_second(at * 60)
    } else {
        return Err(format!(
            "local_time cannot tell the unit of {at}: it takes a time since 1970 in microseconds, milliseconds or minutes, as log --tables shows for each time column"
        ));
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
    const TAKES: &str = "ago takes text such as ago('2h'), and the unit when needed: ago('2h', 'us') in microseconds for the log, ago('2h', 'ms') in milliseconds for the state, ago('2h', 'min') in minutes for state.job_memory";
    let text = |at: usize| given.get_raw(at).as_str().map_err(|_| String::from(TAKES));
    let unit = match given.len() {
        1 => unit_read.ok_or_else(|| {
            format!("the tables the query reads hold times in more than one unit or in none, so ago needs the unit. {TAKES}")
        })?,
        2 => match text(1)? {
            "us" => TimeUnit::Micros,
            "ms" => TimeUnit::Millis,
            "min" => TimeUnit::Minutes,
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
        TimeUnit::Micros => then,
        TimeUnit::Millis => then.div_euclid(1000),
        TimeUnit::Minutes => then.div_euclid(60_000_000),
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
