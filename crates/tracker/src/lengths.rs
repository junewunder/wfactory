use std::collections::BTreeMap;

use jiff::Timestamp;
use machines::Machine;
use machines::unit::{Event, State, is_held};
use rusqlite::{Connection, params};

use crate::{Error, UnitId, parse};

pub const LAST_FINISHED: usize = 50;
pub const LEAST_FINISHED: usize = 5;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Length {
    pub(crate) whole: i64,
    pub(crate) on_a_lane: i64,
}

struct Move {
    at: i64,
    from: State,
    event: Event,
    to: State,
}

fn moves_of(conn: &Connection, unit: UnitId) -> Result<Vec<Move>, Error> {
    let rows: Vec<(i64, String, String, String)> = conn
        .prepare_cached(
            "SELECT at, from_state, event, to_state FROM transition
             WHERE machine = ?1 AND subject = ?2 ORDER BY id",
        )?
        .query_map(params![State::NAME, unit.0], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(at, from, event, to)| {
            Ok(Move {
                at,
                from: parse(unit, "from_state", &from)?,
                event: parse(unit, "event", &event)?,
                to: parse(unit, "to_state", &to)?,
            })
        })
        .collect()
}

fn length_until(moves: &[Move], end: i64) -> Option<Length> {
    let first_claim = moves.iter().find(|moved| moved.event == Event::Claim)?.at;
    let mut on_a_lane = 0;
    let mut taken_at = None;
    for moved in moves {
        match (moved.from, moved.to) {
            (from, to) if is_held(from) && is_held(to) => {}
            (_, State::Claimed) => taken_at = Some(moved.at),
            (from, _) if is_held(from) => {
                on_a_lane += taken_at.take().map_or(0, |taken| moved.at - taken);
            }
            _ => {}
        }
    }
    on_a_lane += taken_at.map_or(0, |taken| end - taken);
    let whole = (end - first_claim).max(0);
    Some(Length {
        whole,
        on_a_lane: on_a_lane.clamp(0, whole),
    })
}

pub(crate) fn length_so_far(
    conn: &Connection,
    unit: UnitId,
    now: Timestamp,
) -> Result<Length, Error> {
    Ok(length_until(&moves_of(conn, unit)?, now.as_millisecond()).unwrap_or_default())
}

pub(crate) fn finished_lengths(conn: &Connection) -> Result<BTreeMap<String, Vec<Length>>, Error> {
    let done: Vec<(i64, String)> = conn
        .prepare_cached(
            "SELECT unit.id, unit.kind FROM unit
             JOIN transition ON transition.machine = ?1 AND transition.subject = unit.id
               AND transition.to_state = ?2
             WHERE unit.state = ?2 GROUP BY unit.id ORDER BY max(transition.id) DESC",
        )?
        .query_map(params![State::NAME, State::Done.to_string()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut lengths: BTreeMap<String, Vec<Length>> = BTreeMap::new();
    for (unit, kind) in done {
        let of_kind = lengths.entry(kind).or_default();
        if of_kind.len() == LAST_FINISHED {
            continue;
        }
        let moves = moves_of(conn, UnitId(unit))?;
        let end = moves.iter().rfind(|moved| moved.to == State::Done);
        of_kind.extend(end.and_then(|end| length_until(&moves, end.at)));
    }
    for of_kind in lengths.values_mut() {
        of_kind.sort_unstable();
    }
    Ok(lengths)
}

pub(crate) fn left_after(
    lengths: &[Length],
    so_far: Length,
    still_needs_its_lane: bool,
) -> Vec<Length> {
    let left: Vec<Length> = lengths
        .iter()
        .filter(|length| {
            length.whole > so_far.whole
                && (!still_needs_its_lane || length.on_a_lane > so_far.on_a_lane)
        })
        .map(|length| {
            let whole = length.whole - so_far.whole;
            Length {
                whole,
                on_a_lane: (length.on_a_lane - so_far.on_a_lane).clamp(0, whole),
            }
        })
        .collect();
    if left.is_empty() {
        lengths.to_vec()
    } else {
        left
    }
}

#[cfg(test)]
mod tests {
    use super::{Length, left_after};

    fn length(whole: i64, on_a_lane: i64) -> Length {
        Length { whole, on_a_lane }
    }

    #[test]
    fn a_unit_at_work_has_left_what_the_longer_ones_took_beyond_it() {
        let lengths = [length(10, 10), length(30, 20), length(50, 25)];
        assert_eq!(
            left_after(&lengths, length(20, 5), true),
            [length(10, 10), length(30, 20)]
        );
        assert_eq!(
            left_after(&lengths, length(25, 22), true),
            [length(25, 3)],
            "one that held its lane for less has no lane time to tell of"
        );
        assert_eq!(
            left_after(&lengths, length(25, 22), false),
            [length(5, 0), length(25, 3)]
        );
    }

    #[test]
    fn a_unit_older_than_every_finished_one_counts_as_begun_again_not_as_nearly_done() {
        let lengths = [length(10, 10), length(30, 20)];
        assert_eq!(left_after(&lengths, length(300, 300), true), lengths);
    }
}
