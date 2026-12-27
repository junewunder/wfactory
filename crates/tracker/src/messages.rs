use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::message::{Event, State};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use store::{Change, Store};

use crate::message_about::About;
use crate::news::NewsKind;
use crate::questions::load_question;
use crate::replies::{new_code, reply_text};
use crate::{
    Cursor, Error, KEEPER_ACTOR, NewsItem, QuestionId, QuestionRef, QuietHours, UnitId, load,
};

pub const FIRST_MESSAGE_PAUSE: SignedDuration = SignedDuration::from_secs(10);
pub const LONGEST_MESSAGE_PAUSE: SignedDuration = SignedDuration::from_mins(15);
const CURSOR_KEY: &str = "messages_cursor";
const KEEPER_WENT: &str =
    "the keeper that sent it ended before it recorded an answer, so it is sent again";
const BY_UNIT: &str = " by unit ";
const HELD_IN_QUIET_HOURS: &str = "held_in_quiet_hours";
const TITLES_NAMED: usize = 8;
pub const REFUSAL_FORGOTTEN: &str =
    "a reason that facts forget removed with the session whose question the message was about";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    News(NewsKind),
    HeldInQuietHours,
}

impl MessageKind {
    pub fn name(self) -> &'static str {
        match self {
            MessageKind::News(kind) => kind.name(),
            MessageKind::HeldInQuietHours => HELD_IN_QUIET_HOURS,
        }
    }

    fn named(name: &str) -> Option<MessageKind> {
        if name == HELD_IN_QUIET_HOURS {
            return Some(MessageKind::HeldInQuietHours);
        }
        NewsKind::named(name).map(MessageKind::News)
    }
}

impl std::fmt::Display for MessageKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl Serialize for MessageKind {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub kind: MessageKind,
    pub factory: String,
    pub line: String,
    pub options: Vec<MessageOption>,
    pub held: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    All,
    AllButWhatWasHeld,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageOption {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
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

struct Quiet {
    id: i64,
    state: State,
    kind: NewsKind,
    line: String,
    about: Option<About>,
}

impl Quiet {
    fn in_states(conn: &Connection, states: [State; 2]) -> Result<Vec<Quiet>, Error> {
        type Found = (i64, String, String, String, Option<String>);
        let read = |row: &Row<'_>| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        };
        let found: Vec<Found> = conn
            .prepare_cached(
                "SELECT id, state, kind, line, about FROM operator_message
                 WHERE state IN (?1, ?2) AND kind != ?3 ORDER BY id",
            )?
            .query_map(
                params![
                    states[0].to_string(),
                    states[1].to_string(),
                    HELD_IN_QUIET_HOURS
                ],
                read,
            )?
            .collect::<Result<_, _>>()?;
        found
            .into_iter()
            .map(|(id, state, kind, line, about)| {
                Ok(Quiet {
                    id,
                    state: state.parse().map_err(|_| corrupt(id, "state", state))?,
                    kind: NewsKind::named(&kind).ok_or_else(|| corrupt(id, "kind", kind))?,
                    line,
                    about: about
                        .map(|about| {
                            serde_json::from_str(&about).map_err(|_| corrupt(id, "about", about))
                        })
                        .transpose()?,
                })
            })
            .collect()
    }

    fn rings(&self, conn: &Connection, quiet: &QuietHours) -> Result<bool, Error> {
        if !quiet.ring_anyway.contains(&self.kind) {
            return Ok(false);
        }
        match self.about.as_ref().and_then(|about| about.run) {
            Some(run) if self.kind == NewsKind::RunEnded => {
                Ok(crate::left::read(conn, run)?.is_none_or(|left| left.had_work()))
            }
            _ => Ok(true),
        }
    }

    fn what_is_left(&self, conn: &Connection, now: Timestamp) -> Result<Vec<String>, Error> {
        let as_it_was = || Ok(vec![self.line.clone()]);
        let Some(about) = &self.about else {
            return as_it_was();
        };
        if is_of_a_stuck_unit(self.kind) {
            let kind = kind_in_words(self.kind);
            return about
                .still_stuck(conn)?
                .into_iter()
                .map(|unit| {
                    let named = unit_in_words(unit, &load(conn, unit)?.title);
                    Ok(on_one_line(&format!("{kind}: {named}")))
                })
                .collect();
        }
        if about.was_settled(conn, self.kind, now)? {
            return Ok(Vec::new());
        }
        as_it_was()
    }
}

fn is_of_a_stuck_unit(kind: NewsKind) -> bool {
    matches!(kind, NewsKind::UnitStuck | NewsKind::StuckAgain)
}

#[derive(Default)]
struct Together {
    run_ended: Option<String>,
    questions: Vec<String>,
    stuck: Vec<String>,
    others: Vec<String>,
}

impl Together {
    fn add(&mut self, kind: NewsKind, lines: Vec<String>) {
        let lines = if kind == NewsKind::RunEnded {
            self.run_ended.replace(lines.concat()).into_iter().collect()
        } else {
            lines
        };
        let among = match kind {
            NewsKind::QuestionAsked => &mut self.questions,
            kind if is_of_a_stuck_unit(kind) => &mut self.stuck,
            _ => &mut self.others,
        };
        for line in lines {
            if !among.contains(&line) {
                among.push(line);
            }
        }
    }

    fn counted(&self) -> Option<String> {
        let counts: Vec<String> = [
            (self.questions.len(), "question", "questions"),
            (self.stuck.len(), "stuck unit", "stuck units"),
            (self.others.len(), "other thing", "other things"),
        ]
        .into_iter()
        .filter(|(count, _, _)| *count > 0)
        .map(|(count, one, more)| format!("{count} {}", if count == 1 { one } else { more }))
        .collect();
        let (last, before) = counts.split_last()?;
        Some(if before.is_empty() {
            last.clone()
        } else {
            format!("{} and {last}", before.join(", "))
        })
    }

    fn in_words(self) -> Option<(MessageKind, String)> {
        let counted = self
            .counted()
            .map(|counted| format!("held in the quiet hours: {counted}"));
        let kind = match self.run_ended {
            Some(_) => MessageKind::News(NewsKind::RunEnded),
            None => MessageKind::HeldInQuietHours,
        };
        let first: Vec<String> = self.run_ended.into_iter().chain(counted).collect();
        if first.is_empty() {
            return None;
        }
        let titles = [self.questions, self.stuck, self.others].concat();
        let more = titles.len().saturating_sub(TITLES_NAMED);
        let lines: Vec<String> = std::iter::once(first.join(", and "))
            .chain(titles.into_iter().take(TITLES_NAMED))
            .chain((more > 0).then(|| format!("and {more} more")))
            .collect();
        Some((kind, lines.join("\n")))
    }
}

struct Kept {
    id: i64,
    state: State,
    tries: u32,
}

impl Kept {
    fn read(conn: &Connection, id: MessageId) -> Result<Kept, Error> {
        let (state, tries): (String, u32) = conn
            .prepare_cached("SELECT state, tries FROM operator_message WHERE id = ?1")?
            .query_row(params![id.0], |row| Ok((row.get(0)?, row.get(1)?)))?;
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

pub fn units_whose_questions_it_tells(lines: &str) -> Vec<UnitId> {
    let mut units: Vec<UnitId> = lines
        .lines()
        .filter_map(unit_whose_question_it_tells)
        .collect();
    units.sort_unstable_by_key(|unit| unit.0);
    units.dedup();
    units
}

fn unit_whose_question_it_tells(line: &str) -> Option<UnitId> {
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
) -> Result<(String, Vec<MessageOption>, Option<QuestionId>), Error> {
    let kind = kind_in_words(item.kind);
    let reference = item
        .question
        .as_deref()
        .and_then(|reference| reference.parse::<QuestionRef>().ok());
    if item.kind == NewsKind::WaitingOnPeople
        && let Some(reference) = &reference
    {
        let question = load_question(conn, reference)?;
        return Ok((
            format!("{kind}: {reference}"),
            Vec::new(),
            Some(question.id),
        ));
    }
    let (line, options, question) = match reference {
        Some(reference) => {
            let question = load_question(conn, &reference)?;
            let by = match question.asked_by {
                Some(by) => {
                    let unit = load(conn, by.unit)?;
                    format!(" by {}", unit_in_words(unit.id, &unit.title))
                }
                None => String::new(),
            };
            let code = new_code(conn)?;
            let options = question
                .options
                .into_iter()
                .map(|option| MessageOption {
                    reply: Some(reply_text(question.id, &option.key, &code)),
                    key: option.key,
                    label: option.label,
                })
                .collect();
            (
                format!("{kind}{by}: {}", question.title),
                options,
                Some(question.id),
            )
        }
        None => {
            let line = match what_it_names(item) {
                Some(names) => format!("{kind}: {names}"),
                None => kind,
            };
            (line, Vec::new(), None)
        }
    };
    Ok((on_one_line(&line), options, question))
}

pub fn messages_not_taken(conn: &Connection) -> Result<Option<MessagesNotTaken>, Error> {
    let found: Option<(u32, String, i64, String)> = conn
        .prepare_cached(
            "SELECT count(*) OVER (), line, min(failed_since) OVER (),
               (SELECT last_why FROM operator_message
                WHERE state IN (?1, ?2, ?3) AND failed_since IS NOT NULL
                ORDER BY failed_at DESC, id DESC LIMIT 1)
             FROM operator_message WHERE state IN (?1, ?2, ?3) AND failed_since IS NOT NULL
             ORDER BY id LIMIT 1",
        )?
        .query_row(
            params![
                State::Waiting.to_string(),
                State::Sending.to_string(),
                State::PutOff.to_string()
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    found
        .map(|(messages, first, since, why)| {
            Ok(MessagesNotTaken {
                messages,
                first: first_and_held(&first).0,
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

impl Quiet {
    fn moves(
        &self,
        change: &mut Change<'_>,
        event: Event,
        detail: serde_json::Value,
        now: Timestamp,
    ) -> Result<(), Error> {
        let to = change.transition(self.id, self.state, event, KEEPER_ACTOR, "", detail, now)?;
        change.sql().execute(
            "UPDATE operator_message SET state = ?2 WHERE id = ?1",
            params![self.id, to.to_string()],
        )?;
        Ok(())
    }
}

fn first_and_held(text: &str) -> (String, Vec<String>) {
    let mut lines = text.lines().map(str::to_owned);
    (lines.next().unwrap_or_default(), lines.collect())
}

fn add(
    conn: &Connection,
    kind: MessageKind,
    text: &str,
    options: &[MessageOption],
    about: Option<&About>,
    now: Timestamp,
) -> Result<i64, Error> {
    conn.execute(
        "INSERT INTO operator_message (kind, line, options, state, created_at, try_at, about)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
        params![
            kind.name(),
            text,
            serde_json::to_string(options)?,
            State::Waiting.to_string(),
            now.as_millisecond(),
            about.map(serde_json::to_string).transpose()?
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

fn log_added(id: i64, kind: MessageKind) {
    tracing::info!(name: "message.added", id, kind = %kind, "message.added");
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
            let (line, options, question) = line_and_options(change.sql(), item)?;
            let kind = MessageKind::News(item.kind);
            let about = About::of(item, question, cursor);
            let id = add(change.sql(), kind, &line, &options, Some(&about), now)?;
            added.push((id, kind));
        }
        change.sql().execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![CURSOR_KEY, cursor.to_string()],
        )?;
        change.commit()?;
        for (id, kind) in added {
            log_added(id, kind);
        }
        Ok(())
    }

    pub fn hold(
        &mut self,
        quiet: &QuietHours,
        run_is_ending: bool,
        now: Timestamp,
    ) -> Result<(), Error> {
        let to_hold = |conn: &Connection| -> Result<Vec<Quiet>, Error> {
            let mut found = Vec::new();
            for message in Quiet::in_states(conn, [State::Waiting, State::PutOff])? {
                let goes_with_the_rest = run_is_ending && message.kind == NewsKind::RunEnded;
                if goes_with_the_rest || !message.rings(conn, quiet)? {
                    found.push(message);
                }
            }
            Ok(found)
        };
        if to_hold(self.store.sql()?)?.is_empty() {
            return Ok(());
        }
        let mut change = self.store.change()?;
        for message in to_hold(change.sql())? {
            let detail = serde_json::json!({ "quiet_hours": quiet.hours });
            message.moves(&mut change, Event::Hold, detail, now)?;
        }
        Ok(change.commit()?)
    }

    pub fn gather_held(&mut self, now: Timestamp) -> Result<(), Error> {
        let held = |conn: &Connection| Quiet::in_states(conn, [State::Held; 2]);
        if held(self.store.sql()?)?.is_empty() {
            return Ok(());
        }
        let mut change = self.store.change()?;
        let mut together = Together::default();
        let mut goes = Vec::new();
        for message in held(change.sql())? {
            let left = message.what_is_left(change.sql(), now)?;
            if left.is_empty() {
                message.moves(&mut change, Event::Settle, serde_json::json!({}), now)?;
            } else {
                together.add(message.kind, left);
                goes.push(message);
            }
        }
        let added = match together.in_words() {
            Some((kind, text)) => {
                let id = add(change.sql(), kind, &text, &[], None, now)?;
                Some((id, kind))
            }
            None => None,
        };
        if let Some((id, _)) = added {
            for message in goes {
                let detail = serde_json::json!({ "message": id });
                message.moves(&mut change, Event::Gather, detail, now)?;
            }
        }
        change.commit()?;
        if let Some((id, kind)) = added {
            log_added(id, kind);
        }
        Ok(())
    }

    pub fn take_over(&mut self, now: Timestamp) -> Result<(), Error> {
        let mut change = self.store.change()?;
        let left: Vec<i64> = change
            .sql()
            .prepare_cached("SELECT id FROM operator_message WHERE state = ?1 ORDER BY id")?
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
        due: Due,
        now: Timestamp,
    ) -> Result<Option<HandedOver>, Error> {
        type Found = (i64, String, String, String);
        let read = |row: &Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?));
        let found: Option<Found> = self
            .store
            .sql()?
            .query_row(
                "SELECT id, kind, line, options FROM operator_message
                 WHERE state IN (?1, ?2) AND try_at <= ?3 AND (?4 OR kind != ?5)
                 ORDER BY tries, id LIMIT 1",
                params![
                    State::Waiting.to_string(),
                    State::PutOff.to_string(),
                    now.as_millisecond(),
                    due == Due::All,
                    HELD_IN_QUIET_HOURS
                ],
                read,
            )
            .optional()?;
        let Some((id, kind, line, options)) = found else {
            return Ok(None);
        };
        let (line, held) = first_and_held(&line);
        let message = Message {
            kind: MessageKind::named(&kind).ok_or_else(|| corrupt(id, "kind", kind))?,
            factory: factory.to_owned(),
            line,
            held,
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
            "SELECT NOT EXISTS (SELECT 1 FROM operator_message WHERE state NOT IN (?1, ?2, ?3))",
            params![
                State::Taken.to_string(),
                State::Gathered.to_string(),
                State::Settled.to_string()
            ],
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
