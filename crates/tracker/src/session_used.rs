use jiff::SignedDuration;
use rusqlite::{Connection, params};

use crate::runs::last_requeued_attempt;
use crate::{Error, UnitId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionUsed {
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub tokens_are_partial: bool,
    pub ran: SignedDuration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitUsed {
    pub input_and_output_tokens: u64,
    pub cached_input_tokens: u64,
    pub sessions_with_tokens_unknown: u32,
    pub ran: SignedDuration,
}

pub fn keep_session_used(conn: &Connection, effect: i64, used: &SessionUsed) -> Result<(), Error> {
    let stored = |tokens: Option<u64>| tokens.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
    conn.execute(
        "INSERT INTO session_used (effect, input_tokens, cached_input_tokens, output_tokens, tokens_are_partial, ran_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            effect,
            stored(used.input_tokens),
            stored(used.cached_input_tokens),
            stored(used.output_tokens),
            used.tokens_are_partial,
            i64::try_from(used.ran.as_millis()).unwrap_or(i64::MAX).max(0),
        ],
    )?;
    Ok(())
}

pub fn used_since_requeue(conn: &Connection, unit: UnitId) -> Result<UnitUsed, Error> {
    let mut query = conn.prepare_cached(
        "SELECT used.input_tokens, used.cached_input_tokens, used.output_tokens,
           coalesce(used.tokens_are_partial, 0),
           max(coalesce(
             used.ran_ms,
             job.ended_at - job.launched_at - coalesce(json_extract(job.ending, '$.asleep_ms'), 0),
             0
           ), 0)
         FROM effect
         LEFT JOIN session_used AS used ON used.effect = effect.id
         LEFT JOIN job ON job.tag = 't' || effect.unit || '.a' || effect.attempt || '.s' || effect.seq
         WHERE effect.unit = ?1 AND effect.kind IN ('session', 'review') AND effect.attempt > ?2
           AND (used.effect IS NOT NULL OR job.id IS NOT NULL)",
    )?;
    let mut rows = query.query(params![unit.0, last_requeued_attempt(conn, unit)?])?;
    let mut total = UnitUsed {
        input_and_output_tokens: 0,
        cached_input_tokens: 0,
        sessions_with_tokens_unknown: 0,
        ran: SignedDuration::ZERO,
    };
    while let Some(row) = rows.next()? {
        let tokens = |column: usize| -> Result<Option<u64>, Error> {
            let stored: Option<i64> = row.get(column)?;
            Ok(stored.map(|n| u64::try_from(n).unwrap_or(0)))
        };
        let (input, cached, output) = (tokens(0)?, tokens(1)?, tokens(2)?);
        let partial: bool = row.get(3)?;
        if partial || input.is_none() || cached.is_none() || output.is_none() {
            total.sessions_with_tokens_unknown += 1;
        }
        total.input_and_output_tokens = total
            .input_and_output_tokens
            .saturating_add(input.unwrap_or(0))
            .saturating_add(output.unwrap_or(0));
        total.cached_input_tokens = total
            .cached_input_tokens
            .saturating_add(cached.unwrap_or(0));
        total.ran = total
            .ran
            .saturating_add(SignedDuration::from_millis(row.get(4)?));
    }
    Ok(total)
}
