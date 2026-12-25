use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use store::Store;
use tracker::{LandingWatch, PULL_REQUEST_LANDED_STEP, Run, StalledLanding, WAIT_STEP};

use crate::Error;
use crate::pull_request::STACK_LANDER_PR_PROBE;
use crate::unlanded::{Unlanded, not_over, unlanded};

const RUN_KEEPS_THE_STACK_LANDER: &str = "the run keeps the stack lander itself now";
const NOTHING_WAITS: &str = "no late pull request is left for a stack lander";
const ONE_LANDED: &str = "a pull request landed";

struct ForTheStackLander {
    unlanded: Unlanded,
    asks_github: bool,
    not_merged_at: Option<Timestamp>,
}

const LAST_WAIT_FOR_THE_STACK_LANDER: &str = "
    SELECT waited.result IS NULL AND probe.met_at IS NULL,
      CASE WHEN probe.met_at IS NULL AND probe.error IS NULL THEN probe.checked_at END
    FROM unit JOIN effect AS waited ON waited.unit = unit.id AND waited.attempt = unit.attempt
    CROSS JOIN json_each(waited.input, '$.on') AS thing
    LEFT JOIN probe ON probe.name = ?3 AND probe.arg = json_extract(thing.value, '$.probe.arg')
    WHERE unit.id = ?1 AND waited.kind = ?2 AND json_extract(thing.value, '$.probe.name') = ?3
    ORDER BY waited.seq DESC LIMIT 1";

fn waiting_for_the_stack_lander(
    store: &Store,
    now: Timestamp,
) -> Result<Vec<ForTheStackLander>, Error> {
    let conn = store.sql()?;
    let mut waiting = Vec::new();
    for unlanded in unlanded(store, now)? {
        let last_wait: Option<(bool, Option<i64>)> = conn
            .prepare_cached(LAST_WAIT_FOR_THE_STACK_LANDER)?
            .query_row(
                params![unlanded.unit.0, WAIT_STEP, STACK_LANDER_PR_PROBE],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((asks_github, not_merged_at)) = last_wait {
            waiting.push(ForTheStackLander {
                unlanded,
                asks_github,
                not_merged_at: not_merged_at
                    .map(|at| time("probe", "checked_at", at))
                    .transpose()?,
            });
        }
    }
    Ok(waiting)
}

const WAITED_FOR_THE_STACK_LANDER: &str = "
    SELECT EXISTS (
      SELECT 1 FROM effect AS waited CROSS JOIN json_each(waited.input, '$.on') AS thing
      WHERE waited.unit = ?1 AND waited.kind = ?2
        AND json_extract(thing.value, '$.probe.name') = ?3
        AND json_extract(thing.value, '$.probe.arg') GLOB ?4 || '@*')";

fn a_late_one_is_left_for_the_stack_lander(
    store: &Store,
    limit: SignedDuration,
    now: Timestamp,
) -> Result<bool, Error> {
    let conn = store.sql()?;
    for passed in not_over(store)? {
        if now.duration_since(passed.could_land_since()) >= limit
            && conn
                .prepare_cached(WAITED_FOR_THE_STACK_LANDER)?
                .query_row(
                    params![
                        passed.unit.0,
                        WAIT_STEP,
                        STACK_LANDER_PR_PROBE,
                        passed.pull_request
                    ],
                    |row| row.get(0),
                )?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

const MERGED: &str = "SELECT CAST(arg AS INTEGER) AS number, min(met_at) AS at FROM probe
    WHERE met_at IS NOT NULL AND json_valid(detail) AND json_extract(detail, '$.pr') = 'merged'
    GROUP BY number";

fn last_landing(conn: &Connection) -> Result<Option<Timestamp>, Error> {
    let merged: Option<i64> = conn
        .prepare_cached(&format!("SELECT max(at) FROM ({MERGED})"))?
        .query_row([], |row| row.get(0))?;
    let landed_unasked: Option<i64> = conn
        .prepare_cached(&format!(
            "SELECT max(ended_at) FROM effect WHERE kind = ?1 AND result IS NOT NULL
               AND json_extract(input, '$.number') NOT IN (SELECT number FROM ({MERGED}))"
        ))?
        .query_row(params![PULL_REQUEST_LANDED_STEP], |row| row.get(0))?;
    let merged = merged.map(|at| time("probe", "met_at", at)).transpose()?;
    let landed_unasked = landed_unasked
        .map(|at| time("effect", "ended_at", at))
        .transpose()?;
    Ok(merged.max(landed_unasked))
}

pub fn last_landing_of_any(store: &Store) -> Result<Option<Timestamp>, Error> {
    let conn = store.sql()?;
    let with_no_pull_request: Option<i64> = conn
        .prepare_cached(
            "SELECT max(at) FROM (
           SELECT max(at) AS at FROM transition WHERE machine = ?1 AND event = ?2
           UNION ALL SELECT max(ended_at) FROM effect
             WHERE kind = 'push' AND json_extract(result, '$.push') = 'landed')",
        )?
        .query_row(params![State::NAME, Event::Land.to_string()], |row| {
            row.get(0)
        })?;
    let with_no_pull_request = with_no_pull_request
        .map(|at| time("transition", "at", at))
        .transpose()?;
    Ok(last_landing(conn)?.max(with_no_pull_request))
}

fn time(table: &'static str, column: &'static str, millis: i64) -> Result<Timestamp, Error> {
    Ok(
        Timestamp::from_millisecond(millis).map_err(|_| tracker::Error::CorruptTime {
            table,
            column,
            value: millis,
        })?,
    )
}

fn says(waiting: &[ForTheStackLander], oldest: &Unlanded, limit: SignedDuration) -> String {
    let wait = match waiting.len() {
        1 => String::from("1 finished pull request was waiting"),
        n => format!("{n} finished pull requests were waiting"),
    };
    format!(
        "after {} minutes with none landed, {wait} for a stack lander, the oldest #{} {:?} (unit {}). This run keeps no stack lander: check that the machine whose run does is awake and on the network, and that its stack lander is up and not stuck.",
        limit.as_mins(),
        oldest.pull_request,
        oldest.title,
        oldest.unit
    )
}

pub(crate) fn watch_landings(
    store: &mut Store,
    run: &Run,
    limit: SignedDuration,
    now: Timestamp,
) -> Result<(), Error> {
    let stalled = tracker::stalled_landing(store.sql()?, run.id)?;
    if run.stack_lander {
        if stalled.is_some() {
            LandingWatch::new(store).resume(run.id, RUN_KEEPS_THE_STACK_LANDER, now)?;
        }
        return Ok(());
    }
    let waiting = waiting_for_the_stack_lander(store, now)?;
    let landed = last_landing(store.sql()?)?;
    if let Some(stalled) = stalled {
        if landed.is_some_and(|landed| landed > stalled.since) {
            LandingWatch::new(store).resume(run.id, ONE_LANDED, now)?;
        } else if waiting.is_empty() && !a_late_one_is_left_for_the_stack_lander(store, limit, now)?
        {
            LandingWatch::new(store).resume(run.id, NOTHING_WAITS, now)?;
        }
        return Ok(());
    }
    let Some(oldest) = waiting.first().map(|first| &first.unlanded) else {
        return Ok(());
    };
    let since = landed
        .into_iter()
        .chain([oldest.could_land_since()])
        .fold(run.started_at, Timestamp::max);
    let mut asked = waiting.iter().filter(|one| one.asks_github).peekable();
    let known_not_landed = asked.peek().is_some()
        && asked.all(|one| {
            one.not_merged_at
                .is_some_and(|at| at.duration_since(since) >= limit)
        });
    if known_not_landed {
        let says = says(&waiting, oldest, limit);
        LandingWatch::new(store).stall(run.id, &StalledLanding { since, says }, now)?;
    }
    Ok(())
}
