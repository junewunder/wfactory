use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::message::{Event, State};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use store::Store;

use crate::news::NewsKind;
use crate::questions::load_question;
use crate::{Cursor, Error, KEEPER_ACTOR, NewsItem, QuestionRef, UnitId, load};

pub const FIRST_MESSAGE_PAUSE: SignedDuration = SignedDuration::from_secs(10);
pub const LONGEST_MESSAGE_PAUSE: SignedDuration = SignedDuration::from_mins(15);
const CURSOR_KEY: &str = "messages_cursor";
const KEEPER_WENT: &str =
    "the keeper that sent it ended before it recorded an answer, so it is sent again";
const BY_UNIT: &str = " by unit ";
pub const REFUSAL_FORGOTTEN: &str =
    "a reason that facts forget removed with the session whose question the message was about";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub kind: NewsKind,
    pub factory: String,
    pub line: String,
    pub options: Vec<MessageOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageOption {
    pub key: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandedOver {
    pub id: MessageId,
    pub tries: u32,
    pub message: Message,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessagesNotTaken {
    pub messages: u32,
    pub first: String,
    pub since: Timestamp,
    pub why: String,
}

struct Kept {
    id: i64,
    state: State,
    tries: u32,
}

impl Kept {
    fn read(conn: &Connection, id: MessageId) -> Result<Kept, Error> {
        let (state, tries): (String, u32) = conn.query_row(
            "SELECT state, tries FROM operator_message WHERE id = ?1",
            params![id.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(Kept {
            id: id.0,
            state: state
                .parse()
                .map_err(|_| corrupt(id.0, "state", state.clone()))?,
            tries,
        })
    }
}

fn corrupt(id: i64, column: &'static str, value: String) -> Error {
    Error::CorruptMessage { id, column, value }
}

pub fn pause_after(tries: u32) -> SignedDuration {
    let doublings = tries.saturating_sub(1).min(16);
    FIRST_MESSAGE_PAUSE
        .saturating_mul(1 << doublings)
        .min(LONGEST_MESSAGE_PAUSE)
}

fn kind_in_words(kind: NewsKind) -> String {
    kind.name().replace('_', " ")
}

pub fn unit_whose_question_it_tells(line: &str) -> Option<UnitId> {
    let by = line
        .strip_prefix(&kind_in_words(NewsKind::QuestionAsked))?
        .strip_prefix(BY_UNIT)?;
    by.split(' ').next()?.parse().ok().map(UnitId)
}

fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn unit_in_words(unit: UnitId, title: &str) -> String {
    format!("unit {unit} \"{title}\"")
}

fn what_it_names(item: &NewsItem) -> Option<String> {
    if let (Some(unit), Some(title)) = (item.unit, &item.title) {
        return Some(unit_in_words(unit, title));
    }
    if let Some([first, others @ ..]) = item.units.as_deref() {
        let first = unit_in_words(first.unit, &first.title);
        let others: Vec<String> = others.iter().map(|other| other.unit.to_string()).collect();
        return Some(match others.as_slice() {
            [] => first,
            [other] => format!("{first}, and for the same cause unit {other}"),
            others => format!(
                "{first}, and for the same cause units {}",
                others.join(", ")
            ),
        });
    }
    if let Some(id) = item.planned_command {
        return Some(format!("command {id}"));
    }
    if let Some(lane) = &item.lane {
        return Some(lane.clone());
    }
    if let Some(numbers) = &item.pull_requests {
        let numbers: Vec<String> = numbers.iter().map(|number| format!("#{number}")).collect();
        return Some(numbers.join(", "));
    }
    item.run.map(|run| format!("run {run}"))
}

fn line_and_options(
    conn: &Connection,
    item: &NewsItem,
) -> Result<(String, Vec<MessageOption>), Error> {
    let kind = kind_in_words(item.kind);
    let reference = item
        .question
        .as_deref()
        .and_then(|reference| reference.parse::<QuestionRef>().ok());
    let (line, options) = match reference {
        Some(reference) => {
            let question = load_question(conn, &reference)?;
            let by = match question.asked_by {
                Some(by) => {
                    let unit = load(conn, by.unit)?;
                    format!(" by {}", unit_in_words(unit.id, &unit.title))
                }
                None => String::new(),
            };
            let options = question
                .options
                .into_iter()
                .map(|option| MessageOption {
                    key: option.key,
                    label: option.label,
                })
                .collect();
            (format!("{kind}{by}: {}", question.title), options)
        }
        None => {
            let line = match what_it_names(item) {
                Some(names) => format!("{kind}: {names}"),
                None => kind,
            };
            (line, Vec::new())
        }
    };
    Ok((on_one_line(&line), options))
}

pub fn messages_not_taken(conn: &Connection) -> Result<Option<MessagesNotTaken>, Error> {
    let found: Option<(u32, String, i64, String)> = conn
        .query_row(
            "SELECT count(*) OVER (), line, min(failed_since) OVER (),
               (SELECT last_why FROM operator_message
                WHERE state != ?1 AND failed_since IS NOT NULL
                ORDER BY failed_at DESC, id DESC LIMIT 1)
             FROM operator_message WHERE state != ?1 AND failed_since IS NOT NULL
             ORDER BY id LIMIT 1",
            params![State::Taken.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    found
        .map(|(messages, first, since, why)| {
            Ok(MessagesNotTaken {
                messages,
                first,
                since: Timestamp::from_millisecond(since).map_err(|_| Error::CorruptTime {
                    table: "operator_message",
                    column: "failed_since",
                    value: since,
                })?,
                why,
            })
        })
        .transpose()
}

pub struct Messages<'store> {
    store: &'store mut Store,
}

impl<'store> Messages<'store> {
    pub fn new(store: &'store mut Store) -> Messages<'store> {
        Messages { store }
    }

    pub fn cursor(&self) -> Result<Option<Cursor>, Error> {
        let kept: Option<String> = self
            .store
            .sql()?
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![CURSOR_KEY],
                |row| row.get(0),
            )
            .optional()?;
        kept.map(|cursor| cursor.parse()).transpose()
    }

    pub fn first_cursor(&mut self, now: Timestamp) -> Result<Cursor, Error> {
        let conn = self.store.sql()?;
        let cursor = match crate::open_run_in(conn)? {
            Some(run) => Cursor::before(conn, run.upped_at)?,
            None => Cursor::now(conn, Cursor::START, now)?,
        };
        self.record(&[], cursor, now)?;
        Ok(cursor)
    }

    pub fn record(
        &mut self,
        items: &[NewsItem],
        cursor: Cursor,
        now: Timestamp,
    ) -> Result<(), Error> {
        let change = self.store.change()?;
        let mut added = Vec::new();
        for item in items {
            let (line, options) = line_and_options(change.sql(), item)?;
            change.sql().execute(
                "INSERT INTO operator_message (kind, line, options, state, created_at, try_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![
                    item.kind.name(),
                    line,
                    serde_json::to_string(&options)?,
                    State::Waiting.to_string(),
                    now.as_millisecond()
                ],
            )?;
            added.push((change.sql().last_insert_rowid(), item.kind));
        }
        change.sql().execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![CURSOR_KEY, cursor.to_string()],
        )?;
        change.commit()?;
        for (id, kind) in added {
            tracing::info!(name: "message.added", id, kind = %kind, "message.added");
        }
        Ok(())
    }

    pub fn take_over(&mut self, now: Timestamp) -> Result<(), Error> {
        let mut change = self.store.change()?;
        let left: Vec<i64> = change
            .sql()
            .prepare("SELECT id FROM operator_message WHERE state = ?1 ORDER BY id")?
            .query_map(params![State::Sending.to_string()], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for id in left {
            let to = change.transition(
                id,
                State::Sending,
                Event::KeeperGone,
                KEEPER_ACTOR,
                KEEPER_WENT,
                serde_json::json!({}),
                now,
            )?;
            change.sql().execute(
                "UPDATE operator_message SET state = ?2, try_at = ?3 WHERE id = ?1",
                params![id, to.to_string(), now.as_millisecond()],
            )?;
        }
        Ok(change.commit()?)
    }

    pub fn send_next(
        &mut self,
        factory: &str,
        now: Timestamp,
    ) -> Result<Option<HandedOver>, Error> {
        type Found = (i64, String, String, String);
        let read = |row: &Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?));
        let found: Option<Found> = self
            .store
            .sql()?
            .query_row(
                "SELECT id, kind, line, options FROM operator_message
                 WHERE state IN (?1, ?2) AND try_at <= ?3 ORDER BY tries, id LIMIT 1",
                params![
                    State::Waiting.to_string(),
                    State::PutOff.to_string(),
                    now.as_millisecond()
                ],
                read,
            )
            .optional()?;
        let Some((id, kind, line, options)) = found else {
            return Ok(None);
        };
        let message = Message {
            kind: NewsKind::named(&kind).ok_or_else(|| corrupt(id, "kind", kind))?,
            factory: factory.to_owned(),
            line,
            options: serde_json::from_str(&options).map_err(|_| corrupt(id, "options", options))?,
        };
        let id = MessageId(id);
        let mut change = self.store.change()?;
        let kept = Kept::read(change.sql(), id)?;
        let tries = kept.tries + 1;
        let to = change.transition(
            kept.id,
            kept.state,
            Event::Send,
            KEEPER_ACTOR,
            "",
            serde_json::json!({ "try": tries }),
            now,
        )?;
        change.sql().execute(
            "UPDATE operator_message SET state = ?2, tries = ?3 WHERE id = ?1",
            params![id.0, to.to_string(), tries],
        )?;
        change.commit()?;
        Ok(Some(HandedOver { id, tries, message }))
    }

    pub fn answered(
        &mut self,
        id: MessageId,
        answer: &Result<(), String>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let mut change = self.store.change()?;
        let kept = Kept::read(change.sql(), id)?;
        let (event, why) = match answer {
            Ok(()) => (Event::Take, ""),
            Err(why) => (Event::Fail, why.as_str()),
        };
        let to = change.transition(
            kept.id,
            kept.state,
            event,
            KEEPER_ACTOR,
            why,
            serde_json::json!({ "try": kept.tries }),
            now,
        )?;
        match answer {
            Ok(()) => change.sql().execute(
                "UPDATE operator_message SET state = ?2 WHERE id = ?1",
                params![id.0, to.to_string()],
            )?,
            Err(_) => change.sql().execute(
                "UPDATE operator_message SET state = ?2, try_at = ?3, last_why = ?4, failed_at = ?5,
                   failed_since = coalesce(failed_since, ?5) WHERE id = ?1",
                params![
                    id.0,
                    to.to_string(),
                    now.saturating_add(pause_after(kept.tries)).unwrap_or(Timestamp::MAX).as_millisecond(),
                    why,
                    now.as_millisecond()
                ],
            )?,
        };
        Ok(change.commit()?)
    }

    pub fn forget_why_refused(&mut self, messages: &[MessageId]) -> Result<(), Error> {
        let change = self.store.change()?;
        for id in messages {
            change.sql().execute(
                "UPDATE operator_message SET last_why = ?2 WHERE id = ?1 AND last_why IS NOT NULL",
                params![id.0, REFUSAL_FORGOTTEN],
            )?;
            change.sql().execute(
                "UPDATE transition SET note = ?4 WHERE machine = ?2 AND subject = ?1 AND event = ?3",
                params![
                    id.0,
                    State::NAME,
                    Event::Fail.to_string(),
                    REFUSAL_FORGOTTEN
                ],
            )?;
        }
        Ok(change.commit()?)
    }

    pub fn all_taken(&self) -> Result<bool, Error> {
        Ok(self.store.sql()?.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM operator_message WHERE state != ?1)",
            params![State::Taken.to_string()],
            |row| row.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::{LONGEST_MESSAGE_PAUSE, pause_after, unit_whose_question_it_tells};
    use crate::UnitId;

    #[test]
    fn a_kept_line_tells_which_unit_asked_the_question_it_is_about() {
        for (line, unit) in [
            (
                "question asked by unit 12 \"Name the maps\": Which names?",
                Some(UnitId(12)),
            ),
            ("question asked: by unit 12 \"Name the maps\"?", None),
            ("unit stuck: unit 12 \"Name the maps\"", None),
        ] {
            assert_eq!(unit_whose_question_it_tells(line), unit, "{line}");
        }
    }

    #[test]
    fn the_pause_before_each_new_try_doubles_up_to_the_longest() {
        assert_eq!(
            [1, 2, 3].map(pause_after),
            [10, 20, 40].map(SignedDuration::from_secs)
        );
        assert_eq!(pause_after(u32::MAX), LONGEST_MESSAGE_PAUSE);
    }
}
