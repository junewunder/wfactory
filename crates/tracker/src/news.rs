use std::fmt::Display;
use std::str::FromStr;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, Serializer};

use crate::blocked::{Blocker, WaitGraph};
use crate::questions::load_question;
use crate::runs::{LANE_HOLDER_PREFIX, RunId};
use crate::waits::moving_without_the_owner;
use crate::{Error, QuestionId, QuestionRef, UnitId};

pub const LONG_WAIT: SignedDuration = SignedDuration::from_mins(30);
pub const LANDER_SEAT: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsKind {
    QuestionAsked,
    UnitStuck,
    BranchBroken,
    LaneLeftDown,
    RunEnded,
    AllWaitOnTheOwner,
    Landed,
    Finished,
    Refused,
    HandedBack,
    BranchMended,
    UsageLimit,
    LongWait,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Wake,
    Summary,
}

impl NewsKind {
    pub const ALL: [NewsKind; 13] = [
        NewsKind::QuestionAsked,
        NewsKind::UnitStuck,
        NewsKind::BranchBroken,
        NewsKind::LaneLeftDown,
        NewsKind::RunEnded,
        NewsKind::AllWaitOnTheOwner,
        NewsKind::Landed,
        NewsKind::Finished,
        NewsKind::Refused,
        NewsKind::HandedBack,
        NewsKind::BranchMended,
        NewsKind::UsageLimit,
        NewsKind::LongWait,
    ];

    pub fn tier(self) -> Tier {
        match self {
            NewsKind::QuestionAsked
            | NewsKind::UnitStuck
            | NewsKind::BranchBroken
            | NewsKind::LaneLeftDown
            | NewsKind::RunEnded
            | NewsKind::AllWaitOnTheOwner => Tier::Wake,
            NewsKind::Landed
            | NewsKind::Finished
            | NewsKind::Refused
            | NewsKind::HandedBack
            | NewsKind::BranchMended
            | NewsKind::UsageLimit
            | NewsKind::LongWait => Tier::Summary,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            NewsKind::QuestionAsked => "question_asked",
            NewsKind::UnitStuck => "unit_stuck",
            NewsKind::BranchBroken => "branch_broken",
            NewsKind::LaneLeftDown => "lane_left_down",
            NewsKind::RunEnded => "run_ended",
            NewsKind::AllWaitOnTheOwner => "all_wait_on_the_owner",
            NewsKind::Landed => "landed",
            NewsKind::Finished => "finished",
            NewsKind::Refused => "refused",
            NewsKind::HandedBack => "handed_back",
            NewsKind::BranchMended => "branch_mended",
            NewsKind::UsageLimit => "usage_limit",
            NewsKind::LongWait => "long_wait",
        }
    }
}

impl Display for NewsKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub transition: i64,
    pub question: i64,
    pub at: i64,
}

impl Cursor {
    pub const START: Cursor = Cursor {
        transition: 0,
        question: 0,
        at: 0,
    };

    pub fn before(conn: &Connection, at: Timestamp) -> Result<Cursor, Error> {
        let at = at.as_millisecond();
        let max = |sql: &str| -> Result<i64, Error> {
            Ok(conn
                .query_row(sql, params![at], |row| row.get::<_, Option<i64>>(0))?
                .unwrap_or(0))
        };
        Ok(Cursor {
            transition: max("SELECT max(id) FROM transition WHERE at < ?1")?,
            question: max("SELECT max(id) FROM question WHERE created_at < ?1")?,
            at: at.saturating_sub(1),
        })
    }

    pub fn now(conn: &Connection, after: Cursor) -> Result<Cursor, Error> {
        let max = |sql: &str| -> Result<i64, Error> {
            Ok(conn
                .query_row(sql, [], |row| row.get::<_, Option<i64>>(0))?
                .unwrap_or(0))
        };
        Ok(Cursor {
            transition: max("SELECT max(id) FROM transition")?.max(after.transition),
            question: max("SELECT max(id) FROM question")?.max(after.question),
            at: max("SELECT max(at) FROM (
                   SELECT max(at) AS at FROM lane_left_down
                   UNION ALL SELECT max(ended_at) FROM run
                   UNION ALL SELECT max(at) FROM attempt_not_counted)")?
            .max(after.at),
        })
    }
}

impl Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.transition, self.question, self.at)
    }
}

impl FromStr for Cursor {
    type Err = Error;

    fn from_str(text: &str) -> Result<Cursor, Error> {
        let wrong = || Error::NotACursor(text.to_owned());
        let parts: Vec<i64> = text
            .split('.')
            .map(|part| part.parse::<i64>().map_err(|_| wrong()))
            .collect::<Result<_, _>>()?;
        match parts.as_slice() {
            [transition, question, at] if parts.iter().all(|part| *part >= 0) => Ok(Cursor {
                transition: *transition,
                question: *question,
                at: *at,
            }),
            _ => Err(wrong()),
        }
    }
}

impl Serialize for Cursor {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewsItem {
    pub kind: NewsKind,
    pub at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<UnitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub says: String,
}

impl NewsItem {
    fn new(kind: NewsKind, at: Timestamp, says: String) -> NewsItem {
        NewsItem {
            kind,
            at,
            unit: None,
            title: None,
            question: None,
            waiting: None,
            run: None,
            lane: None,
            commit: None,
            says,
        }
    }

    fn of_unit(mut self, unit: UnitId, title: String) -> NewsItem {
        self.unit = Some(unit);
        self.title = Some(title);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct News {
    pub after: Cursor,
    pub cursor: Cursor,
    pub items: Vec<NewsItem>,
}

fn time(table: &'static str, column: &'static str, ms: i64) -> Result<Timestamp, Error> {
    Timestamp::from_millisecond(ms).map_err(|_| Error::CorruptTime {
        table,
        column,
        value: ms,
    })
}

fn seat_name(seat: u32) -> String {
    if seat == LANDER_SEAT {
        String::from("lander")
    } else {
        format!("{LANE_HOLDER_PREFIX}{seat}")
    }
}

struct Moved {
    id: i64,
    unit: UnitId,
    title: String,
    at: Timestamp,
    event: String,
    note: String,
    candidate: Option<i64>,
}

pub fn news(
    conn: &Connection,
    after: Cursor,
    now: Timestamp,
    usage_limit_ended: &str,
) -> Result<News, Error> {
    let cursor = Cursor::now(conn, after)?;
    let mut items = Vec::new();
    let graph = WaitGraph::read(conn)?;
    let questions: Vec<i64> = conn
        .prepare(
            "SELECT id FROM question WHERE id > ?1 AND id <= ?2 AND resolved_at IS NULL ORDER BY id",
        )?
        .query_map(params![after.question, cursor.question], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    for id in questions {
        let question = load_question(conn, &QuestionRef::Id(QuestionId(id)))?;
        let waiting = graph.count_above(Blocker::Question(question.id));
        let mut item = NewsItem::new(
            NewsKind::QuestionAsked,
            question.created_at,
            format!(
                "{} {:?} is asked, and {} on it",
                question.reference(),
                question.title,
                if waiting == 1 {
                    String::from("1 unit waits")
                } else {
                    format!("{waiting} units wait")
                }
            ),
        );
        item.question = Some(question.reference().to_string());
        item.title = Some(question.title);
        item.waiting = Some(waiting);
        items.push(item);
    }
    let moved: Vec<Moved> = conn
        .prepare(
            "SELECT transition.id, transition.subject, unit.title, transition.at, transition.event, transition.note,
                    json_extract(transition.detail, '$.candidate')
             FROM transition JOIN unit ON unit.id = transition.subject
             WHERE transition.machine = ?1 AND transition.id > ?2 AND transition.id <= ?3
               AND transition.event IN ('escalate', 'land', 'finish', 'refuse', 'release', 'put_back', 'resume')
             ORDER BY transition.id",
        )?
        .query_map(
            params![State::NAME, after.transition, cursor.transition],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                ))
            },
        )?
        .map(|row| {
            let (id, unit, title, at, event, note, candidate) = row?;
            Ok(Moved {
                id,
                unit: UnitId(unit),
                title,
                at: time("transition", "at", at)?,
                event,
                note,
                candidate,
            })
        })
        .collect::<Result<_, Error>>()?;
    for moved in moved {
        items.extend(told(conn, &moved)?);
    }
    let left_down: Vec<(i64, u32, String, i64)> = conn
        .prepare("SELECT run, lane, why, at FROM lane_left_down WHERE at > ?1 AND at <= ?2")?
        .query_map(params![after.at, cursor.at], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    for (run, seat, why, at) in left_down {
        let lane = seat_name(seat);
        let mut item = NewsItem::new(
            NewsKind::LaneLeftDown,
            time("lane_left_down", "at", at)?,
            format!("{lane} is left down: {why}"),
        );
        item.run = Some(RunId(run));
        item.lane = Some(lane);
        items.push(item);
    }
    let ended: Vec<(i64, i64)> = conn
        .prepare("SELECT id, ended_at FROM run WHERE ended_at > ?1 AND ended_at <= ?2")?
        .query_map(params![after.at, cursor.at], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    for (run, at) in ended {
        let mut item = NewsItem::new(
            NewsKind::RunEnded,
            time("run", "ended_at", at)?,
            format!("run {run} ended"),
        );
        item.run = Some(RunId(run));
        items.push(item);
    }
    let limited: Vec<(i64, String, String, i64)> = conn
        .prepare(
            "SELECT attempt_not_counted.unit, unit.title, attempt_not_counted.why, attempt_not_counted.at
             FROM attempt_not_counted JOIN unit ON unit.id = attempt_not_counted.unit
             WHERE substr(attempt_not_counted.why, 1, length(?3)) = ?3
               AND attempt_not_counted.at > ?1 AND attempt_not_counted.at <= ?2",
        )?
        .query_map(params![after.at, cursor.at, usage_limit_ended], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    for (unit, title, why, at) in limited {
        items.push(
            NewsItem::new(
                NewsKind::UsageLimit,
                time("attempt_not_counted", "at", at)?,
                why,
            )
            .of_unit(UnitId(unit), title),
        );
    }
    if cursor.transition > after.transition
        && let Some(item) = all_wait_on_the_owner(conn, cursor, now)?
    {
        items.push(item);
    }
    items.sort_by_key(|item| item.at);
    Ok(News {
        after,
        cursor,
        items,
    })
}

fn all_wait_on_the_owner(
    conn: &Connection,
    cursor: Cursor,
    now: Timestamp,
) -> Result<Option<NewsItem>, Error> {
    let open: u32 = conn.query_row(
        "SELECT count(*) FROM unit WHERE state NOT IN ('done', 'dropped')",
        [],
        |row| row.get(0),
    )?;
    if open == 0 || !moving_without_the_owner(conn, now)?.is_empty() {
        return Ok(None);
    }
    let at: i64 = conn.query_row(
        "SELECT at FROM transition WHERE id = ?1",
        params![cursor.transition],
        |row| row.get(0),
    )?;
    Ok(Some(NewsItem::new(
        NewsKind::AllWaitOnTheOwner,
        time("transition", "at", at)?,
        format!(
            "every unit left waits on the owner: {open} unit{} move only once the owner acts",
            if open == 1 { "" } else { "s" }
        ),
    )))
}

fn told(conn: &Connection, moved: &Moved) -> Result<Vec<NewsItem>, Error> {
    let item = |kind: NewsKind, says: String| {
        NewsItem::new(kind, moved.at, says).of_unit(moved.unit, moved.title.clone())
    };
    let event = |event: Event| moved.event == event.to_string();
    if event(Event::Escalate) {
        return Ok(vec![item(NewsKind::UnitStuck, moved.note.clone())]);
    }
    if event(Event::Refuse) {
        return Ok(vec![item(NewsKind::Refused, moved.note.clone())]);
    }
    if event(Event::Release) {
        return Ok(vec![item(NewsKind::HandedBack, moved.note.clone())]);
    }
    if event(Event::Finish) {
        return Ok(vec![item(NewsKind::Finished, moved.note.clone())]);
    }
    if event(Event::Land) {
        let landed: Option<String> = match moved.candidate {
            Some(candidate) => conn
                .query_row(
                    "SELECT landed FROM candidate WHERE id = ?1",
                    params![candidate],
                    |row| row.get(0),
                )
                .optional()?
                .flatten(),
            None => None,
        };
        let mended = broken_since_last_land(conn, moved.id)?;
        let says = match &landed {
            Some(commit) => format!("landed {commit}"),
            None => String::from("landed"),
        };
        let mut found = item(NewsKind::Landed, says);
        found.commit.clone_from(&landed);
        let mut told = vec![found];
        if let Some(broken) = mended {
            let mut mended = item(
                NewsKind::BranchMended,
                format!("the branch passes again, broken since {broken}"),
            );
            mended.commit = landed;
            told.push(mended);
        }
        return Ok(told);
    }
    if event(Event::PutBack) {
        let Some(candidate) = moved.candidate else {
            return Ok(Vec::new());
        };
        let base: Option<String> = conn
            .query_row(
                "SELECT broken_base FROM candidate WHERE id = ?1",
                params![candidate],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let Some(base) = base else {
            return Ok(Vec::new());
        };
        let told_before: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM transition JOIN candidate ON candidate.id = json_extract(transition.detail, '$.candidate')
             WHERE transition.machine = ?1 AND transition.event = ?2 AND transition.id < ?3 AND candidate.broken_base = ?4)",
            params![State::NAME, Event::PutBack.to_string(), moved.id, base],
            |row| row.get(0),
        )?;
        if told_before {
            return Ok(Vec::new());
        }
        let failing = failing_checks(conn, &base)?;
        let mut found = item(
            NewsKind::BranchBroken,
            if failing.is_empty() {
                format!("the branch is broken at {base}")
            } else {
                format!(
                    "the branch is broken at {base}: {} fails",
                    failing.join(", ")
                )
            },
        );
        found.commit = Some(base);
        return Ok(vec![found]);
    }
    if event(Event::Resume) {
        let suspended: Option<i64> = conn
            .query_row(
                "SELECT at FROM transition WHERE machine = ?1 AND subject = ?2 AND event = ?3 AND id < ?4 ORDER BY id DESC LIMIT 1",
                params![State::NAME, moved.unit.0, Event::Suspend.to_string(), moved.id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(suspended) = suspended else {
            return Ok(Vec::new());
        };
        let waited = moved
            .at
            .duration_since(time("transition", "at", suspended)?);
        if waited < LONG_WAIT {
            return Ok(Vec::new());
        }
        return Ok(vec![item(
            NewsKind::LongWait,
            format!("waited {waited:#} before it went on: {}", moved.note),
        )]);
    }
    Ok(Vec::new())
}

fn broken_since_last_land(conn: &Connection, land: i64) -> Result<Option<String>, Error> {
    let previous: i64 = conn
        .query_row(
            "SELECT max(id) FROM transition WHERE machine = ?1 AND event = ?2 AND id < ?3",
            params![State::NAME, Event::Land.to_string(), land],
            |row| row.get::<_, Option<i64>>(0),
        )?
        .unwrap_or(0);
    Ok(conn
        .query_row(
            "SELECT candidate.broken_base FROM transition JOIN candidate ON candidate.id = json_extract(transition.detail, '$.candidate')
             WHERE transition.machine = ?1 AND transition.event = ?2 AND transition.id > ?3 AND transition.id < ?4
               AND candidate.broken_base IS NOT NULL
             ORDER BY transition.id LIMIT 1",
            params![State::NAME, Event::PutBack.to_string(), previous, land],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn failing_checks(conn: &Connection, commit: &str) -> Result<Vec<String>, Error> {
    Ok(conn
        .prepare(
            "SELECT DISTINCT check_name FROM check_run WHERE commit_id = ?1 AND verdict = 'fail' ORDER BY check_name",
        )?
        .query_map(params![commit], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LandedUnit {
    pub unit: UnitId,
    pub title: String,
    pub at: Timestamp,
    pub commit: Option<String>,
}

pub fn landed_since(conn: &Connection, since: Timestamp) -> Result<Vec<LandedUnit>, Error> {
    let rows: Vec<(i64, String, i64, Option<String>)> = conn
        .prepare(
            "SELECT transition.subject, unit.title, transition.at, candidate.landed
             FROM transition JOIN unit ON unit.id = transition.subject
             LEFT JOIN candidate ON candidate.id = json_extract(transition.detail, '$.candidate')
             WHERE transition.machine = ?1 AND transition.event = ?2 AND transition.at >= ?3
             ORDER BY transition.id",
        )?
        .query_map(
            params![State::NAME, Event::Land.to_string(), since.as_millisecond()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(unit, title, at, commit)| {
            Ok(LandedUnit {
                unit: UnitId(unit),
                title,
                at: time("transition", "at", at)?,
                commit,
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrokenAt {
    pub commit: String,
    pub since: Timestamp,
    pub failing: Vec<String>,
}

pub fn broken_branch(conn: &Connection) -> Result<Vec<BrokenAt>, Error> {
    let rows: Vec<(String, i64)> = conn
        .prepare(
            "SELECT candidate.broken_base, min(transition.at) FROM unit
             JOIN candidate ON candidate.id = unit.candidate
             JOIN transition ON transition.machine = ?1 AND transition.event = ?2
               AND json_extract(transition.detail, '$.candidate') IN
                 (SELECT id FROM candidate AS tried WHERE tried.broken_base = candidate.broken_base)
             WHERE unit.state = 'ready_to_land' AND candidate.broken_base IS NOT NULL
             GROUP BY candidate.broken_base
             ORDER BY min(transition.at), candidate.broken_base",
        )?
        .query_map(params![State::NAME, Event::PutBack.to_string()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(commit, since)| {
            Ok(BrokenAt {
                failing: failing_checks(conn, &commit)?,
                since: time("transition", "at", since)?,
                commit,
            })
        })
        .collect()
}

pub fn last_run_start(conn: &Connection) -> Result<Option<Timestamp>, Error> {
    conn.query_row(
        "SELECT started_at FROM run ORDER BY id DESC LIMIT 1",
        [],
        |row| row.get::<_, i64>(0),
    )
    .optional()?
    .map(|at| time("run", "started_at", at))
    .transpose()
}
