use std::collections::BTreeSet;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::question::{Event, State};
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};
use serde::Serialize;
use store::{Change, Store};

use crate::acting::{Stood, log_owner_action};
use crate::needs::{CLAIMABLE, insert_need, resolved};
use crate::question_defaults::keep_the_most_careful_time;
use crate::types::question_ref;
use crate::{
    Answer, AskedBy, Asking, Cursor, Error, GithubReply, NewQuestion, On, OwnerAction, Question,
    QuestionId, QuestionOption, QuestionRef, Reply, Resolution, Resolved, Settled, TAKEN,
    TakesDefault, Tracker, Unit, UnitId, is_option_key, is_question_name, load,
};

const QUESTION_COLUMNS: &str = "question.id, question.name, question.title, question.detail, question.options, question.default_option, question.asked_by_unit, question.asked_by_attempt, question.created_at, question.resolved_at, question.resolution, question.chosen, question.note, question.default_after_ms, question.waited_ms,
  CASE WHEN question.resolved_at IS NULL THEN (
    SELECT count(*) FROM need JOIN unit ON unit.id = need.unit
    WHERE need.on_question = question.id AND unit.state NOT IN ('done', 'dropped')
  ) ELSE 0 END,
  (SELECT json_extract(detail, '$.github') FROM transition WHERE machine = 'question' AND subject = question.id)";

const COMMENTS_CURSOR: &str = "question_comments_cursor";
const COMMENTS_RETRY: &str = "question_comments_retry";

pub fn question_approver(conn: &Connection, by: Option<AskedBy>) -> Result<Option<String>, Error> {
    let Some(by) = by else {
        return Ok(None);
    };
    Ok(crate::issue_people_at(conn, by.unit, Some(by.attempt))?
        .map(|people| people.approved_by)
        .filter(|login| {
            !login.is_empty()
                && login != "unknown"
                && login
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        }))
}

pub(crate) fn tell_question_at() -> String {
    let limit = format!(
        "question.created_at + {}",
        millis(SignedDuration::from_mins(6))
    );
    format!(
        "coalesce((
            SELECT min({limit}, coalesce(ended_at, {limit}),
                       coalesce(question.kept_local_at, question.posted_at, {limit}))
            FROM run WHERE started_at <= question.created_at
              AND (ended_at IS NULL OR ended_at >= question.created_at)
            ORDER BY run.id DESC LIMIT 1
         ), question.created_at)"
    )
}

pub(crate) fn question_waits_on_you(
    conn: &Connection,
    id: QuestionId,
    posts_questions: bool,
    cursor: Cursor,
) -> Result<bool, Error> {
    let (you, due): (bool, bool) = conn
        .prepare_cached(&format!(
            "SELECT resolved_at IS NULL AND asked_you IS NOT 0, {} <= max(created_at, ?2)
         FROM question WHERE id = ?1",
            tell_question_at()
        ))?
        .query_row(params![id.0, cursor.at], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    if !you || due || !posts_questions {
        return Ok(you);
    }
    let question = load_question(conn, &QuestionRef::Id(id))?;
    Ok(question_approver(conn, question.asked_by)?.is_none())
}

pub fn record_question_recipient(
    store: &mut Store,
    id: QuestionId,
    recipient: &str,
    viewer: &str,
    now: Timestamp,
) -> Result<(), Error> {
    let change = store.change()?;
    let you = viewer.eq_ignore_ascii_case(recipient);
    let recorded = change.sql().execute(
        "UPDATE question SET recipient = ?2, asked_you = ?3, posted_at = ?4
         WHERE id = ?1 AND resolved_at IS NULL AND (recipient IS NOT ?2 OR asked_you IS NOT ?3)",
        params![id.0, recipient, you, now.as_millisecond()],
    )?;
    change.commit()?;
    if recorded > 0 {
        tracing::info!(name: "question.recipient", question = id.0, recipient, you, "question.recipient");
    }
    Ok(())
}

pub struct Recipient {
    pub login: String,
    pub you: bool,
    pub since: Timestamp,
}

pub fn asked_of(conn: &Connection, question: &Question) -> Result<Option<Recipient>, Error> {
    let row = conn
        .query_row(
            "SELECT recipient, asked_you, posted_at FROM question WHERE id = ?1 AND recipient IS NOT NULL",
            [question.id.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    row.map(|(login, you, at)| {
        let since = Timestamp::from_millisecond(at).map_err(|_| Error::CorruptTime {
            table: "question",
            column: "posted_at",
            value: at,
        })?;
        Ok(Recipient { login, you, since })
    })
    .transpose()
}

pub struct QuestionChange {
    pub question: Question,
    pub settled_by: Option<String>,
}

pub fn question_changes(
    store: &mut Store,
    now: Timestamp,
) -> Result<(Cursor, Vec<QuestionChange>), Error> {
    let conn = store.sql()?;
    let through = Cursor::now(conn, Cursor::START, now)?;
    let kept: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [COMMENTS_CURSOR],
            |row| row.get(0),
        )
        .optional()?;
    let after = match kept {
        Some(kept) => kept.parse()?,
        None => {
            let first = Cursor {
                question: 0,
                ..through
            };
            record_question_comments(store, first, &[], now)?;
            first
        }
    };
    let conn = store.sql()?;
    let mut statement = conn.prepare_cached(
        "WITH changed(id) AS (
           SELECT id FROM question WHERE resolved_at IS NULL AND id <= ?2
           UNION
           SELECT subject FROM transition WHERE machine = ?1 AND id > ?3 AND id <= ?4
           UNION
           SELECT value FROM json_each((SELECT value FROM meta WHERE key = ?5))
         )
         SELECT question.id, transition.actor FROM changed
         JOIN question ON question.id = changed.id
         LEFT JOIN transition ON transition.machine = ?1 AND transition.subject = question.id
         WHERE question.asked_by_unit IS NOT NULL
           AND (question.resolved_at IS NULL OR transition.id <= ?4)
         ORDER BY question.id",
    )?;
    let mut rows = statement.query(params![
        State::NAME,
        through.question,
        after.transition,
        through.transition,
        COMMENTS_RETRY
    ])?;
    let mut changes = Vec::new();
    while let Some(row) = rows.next()? {
        let id = QuestionId(row.get(0)?);
        changes.push(QuestionChange {
            question: load_question(conn, &QuestionRef::Id(id))?,
            settled_by: row.get(1)?,
        });
    }
    Ok((through, changes))
}

pub fn record_question_comments(
    store: &mut Store,
    through: Cursor,
    retry: &[QuestionId],
    now: Timestamp,
) -> Result<(), Error> {
    let change = store.change()?;
    let kept_local = change.sql().execute(
        "UPDATE question SET kept_local_at = ?2
         WHERE id <= ?1 AND asked_by_unit IS NOT NULL AND resolved_at IS NULL
           AND posted_at IS NULL AND kept_local_at IS NULL",
        params![through.question, now.as_millisecond()],
    )?;
    change.sql().execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2), (?3, ?4)",
        params![
            COMMENTS_CURSOR,
            through.to_string(),
            COMMENTS_RETRY,
            serde_json::to_string(retry)?
        ],
    )?;
    change.commit()?;
    tracing::info!(name: "question.comments_recorded", %through, ?retry, kept_local, "question.comments_recorded");
    Ok(())
}

impl Tracker<'_> {
    pub fn add_question(
        &mut self,
        new: &NewQuestion<'_>,
        now: Timestamp,
    ) -> Result<Question, Error> {
        let change = self.begin()?;
        let question = insert_question(change.sql(), new, now)?;
        change.commit()?;
        log_question_added(&question, new.blocks);
        Ok(question)
    }

    pub fn answer(
        &mut self,
        question: &QuestionRef,
        key: Option<&str>,
        note: &str,
        now: Timestamp,
    ) -> Result<Settled, Error> {
        let by_hand = (Event::Answer, OwnerAction::Answer, Resolved::Answered);
        self.resolve(question, by_hand, key, note, None, now)
    }

    pub fn answer_from_github(
        &mut self,
        question: QuestionId,
        key: Option<&str>,
        note: &str,
        reply: &GithubReply,
        now: Timestamp,
    ) -> Result<Settled, Error> {
        let answer = (Event::Answer, OwnerAction::Answer, Resolved::Answered);
        self.resolve(
            &QuestionRef::Id(question),
            answer,
            key,
            note,
            Some(reply),
            now,
        )
    }

    pub fn withdraw(
        &mut self,
        question: &QuestionRef,
        note: &str,
        now: Timestamp,
    ) -> Result<Settled, Error> {
        let by_hand = (Event::Withdraw, OwnerAction::Withdraw, Resolved::Withdrawn);
        self.resolve(question, by_hand, None, note, None, now)
    }

    fn resolve(
        &mut self,
        reference: &QuestionRef,
        (event, action, how): (Event, OwnerAction, Resolved),
        key: Option<&str>,
        note: &str,
        github: Option<&GithubReply>,
        now: Timestamp,
    ) -> Result<Settled, Error> {
        let actor = github
            .map_or(self.acting.name(), |reply| &reply.login)
            .to_owned();
        let mut change = self.begin()?;
        let before = check_resolution(change.sql(), reference, how, (key, note))?;
        let settled = settle(
            &mut change,
            &before,
            (event, &actor),
            (key, note),
            github,
            now,
        )?;
        change.commit()?;
        log_resolved(&settled, &actor);
        log_owner_action(&actor, action, note, &[], &Stood::Question(&before));
        Ok(settled)
    }

    pub fn questions(&self) -> Result<Vec<Question>, Error> {
        let rows: Vec<QuestionRow> = self
            .store
            .sql()?
            .prepare_cached(&format!(
                "SELECT {QUESTION_COLUMNS} FROM question ORDER BY resolved_at IS NOT NULL, id"
            ))?
            .query_map([], QuestionRow::read)?
            .collect::<Result<_, _>>()?;
        rows.into_iter().map(QuestionRow::into_question).collect()
    }

    pub fn question(&self, reference: &QuestionRef) -> Result<(Question, Vec<Unit>), Error> {
        let conn = self.store.sql()?;
        let question = load_question(conn, reference)?;
        let needing: Vec<i64> = conn
            .prepare_cached("SELECT unit FROM need WHERE on_question = ?1 ORDER BY unit")?
            .query_map(params![question.id.0], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        let units = needing
            .into_iter()
            .map(|id| load(conn, UnitId(id)))
            .collect::<Result<_, _>>()?;
        Ok((question, units))
    }

    pub fn answers(&self, unit: UnitId) -> Result<Vec<Answer>, Error> {
        answers(self.store.sql()?, unit)
    }
}

pub(crate) fn settle(
    change: &mut Change<'_>,
    open: &Question,
    (event, actor): (Event, &str),
    (key, note): (Option<&str>, &str),
    github: Option<&GithubReply>,
    now: Timestamp,
) -> Result<Settled, Error> {
    let settled = change.transition(
        open.id.0,
        State::INITIAL,
        event,
        actor,
        "",
        match github {
            Some(reply) => serde_json::json!({"github": reply}),
            None => serde_json::json!({}),
        },
        now,
    )?;
    change.sql().execute(
        "UPDATE question SET resolved_at = ?1, resolution = ?2, chosen = ?3, note = ?4 WHERE id = ?5",
        params![now.as_millisecond(), settled.to_string(), key, note, open.id.0],
    )?;
    Ok(Settled {
        question: load_question(change.sql(), &QuestionRef::Id(open.id))?,
        released: released_by(change.sql(), open.id, now)?,
        stuck_askers: stuck_askers(change.sql(), open.id)?,
    })
}

pub(crate) fn log_resolved(settled: &Settled, actor: &str) {
    let question = &settled.question;
    let (chosen, note) = match &question.resolution {
        None => return,
        Some(Resolution::Answered { chosen, note, .. }) => (chosen.as_deref(), note),
        Some(Resolution::Withdrawn { note, .. }) => (None, note),
        Some(Resolution::Defaulted { chosen, note, .. }) => (Some(chosen.as_str()), note),
    };
    tracing::info!(
        name: "question.resolved",
        question = question.id.0,
        reference = %question.reference(),
        resolution = question.resolution.as_ref().map(|how| how.resolved().to_string()),
        actor,
        chosen,
        note = note.as_str(),
        released = settled.released.iter().map(|unit| unit.id.to_string()).collect::<Vec<_>>().join(" "),
        "question.resolved"
    );
}

pub fn insert_question(
    conn: &Connection,
    new: &NewQuestion<'_>,
    now: Timestamp,
) -> Result<Question, Error> {
    check_new(new)?;
    if let Some(name) = new.name
        && question_id(conn, &QuestionRef::Name(name.to_owned()))?.is_some()
    {
        return Err(Error::QuestionExists(name.to_owned()));
    }
    let options = serde_json::json!(new.options).to_string();
    conn.execute(
        "INSERT INTO question (name, title, detail, options, default_option, asked_by_unit, asked_by_attempt, created_at, default_after_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            new.name,
            new.title,
            new.detail,
            options,
            new.default,
            new.asked_by.map(|asked| asked.unit.0),
            new.asked_by.map(|asked| asked.attempt),
            now.as_millisecond(),
            new.default_after.map(millis)
        ],
    )?;
    let id = QuestionId(conn.last_insert_rowid());
    let reference = question_ref(id, new.name);
    for unit in new.blocks {
        insert_need(conn, *unit, &On::Question(reference.clone()))?;
    }
    load_question(conn, &QuestionRef::Id(id))
}

pub fn log_question_added(question: &Question, blocks: &[UnitId]) {
    let reference = question.reference();
    tracing::info!(
        name: "question.added",
        question = question.id.0,
        reference = %reference,
        title = question.title,
        options = question.keys(),
        default_after_ms = question.takes_default.as_ref().map(|takes| millis(takes.after)),
        asked_by_unit = question.asked_by.map(|asked| asked.unit.0),
        asked_by_attempt = question.asked_by.map(|asked| asked.attempt),
        "question.added"
    );
    for unit in blocks {
        tracing::info!(name: "need.added", unit = unit.0, on = %reference, "need.added");
    }
}

pub fn answers(conn: &Connection, unit: UnitId) -> Result<Vec<Answer>, Error> {
    let rows: Vec<QuestionRow> = conn
        .prepare_cached(&format!(
            "SELECT {QUESTION_COLUMNS} FROM question
             LEFT JOIN need ON need.on_question = question.id AND need.unit = ?1
             WHERE question.resolved_at IS NOT NULL AND (
                 need.id IS NOT NULL OR question.id IN (
                     SELECT asked.question FROM effect JOIN asked ON asked.effect = effect.id
                     WHERE effect.unit = ?1
                 )
             )
             ORDER BY need.id NULLS LAST, question.id"
        ))?
        .query_map(params![unit.0], QuestionRow::read)?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(QuestionRow::into_question)
        .filter_map(|question| question.map(answer_of).transpose())
        .collect()
}

fn answer_of(question: Question) -> Option<Answer> {
    let reply = match question.resolution.as_ref()? {
        Resolution::Answered {
            chosen,
            note,
            github,
            ..
        } => Reply::Answered {
            github: github.clone(),
            option: chosen
                .as_deref()
                .and_then(|key| question.option(key))
                .cloned(),
            note: note.clone(),
        },
        Resolution::Withdrawn { note, .. } => Reply::Withdrawn { note: note.clone() },
        Resolution::Defaulted { chosen, note, .. } => Reply::Defaulted {
            option: question.option(chosen).cloned(),
            note: note.clone(),
        },
    };
    Some(Answer {
        question: question.id,
        title: question.title,
        reply,
    })
}

pub(crate) fn millis(time: SignedDuration) -> i64 {
    i64::try_from(time.as_millis()).unwrap_or(i64::MAX)
}

fn check_new(new: &NewQuestion<'_>) -> Result<(), Error> {
    if let Some(name) = new.name
        && !is_question_name(name)
    {
        return Err(Error::BadQuestionName(name.to_owned()));
    }
    if new.title.is_empty() {
        return Err(Error::EmptyQuestionTitle);
    }
    if let [only] = new.options {
        return Err(Error::OneOption(only.key.clone()));
    }
    let mut seen = BTreeSet::new();
    for option in new.options {
        if !is_option_key(&option.key) {
            return Err(Error::BadOptionKey(option.key.clone()));
        }
        if option.label.is_empty() || option.changes.is_empty() {
            return Err(Error::IncompleteOption(option.key.clone()));
        }
        if !seen.insert(option.key.as_str()) {
            return Err(Error::RepeatedOption(option.key.clone()));
        }
    }
    if let Some(default) = new.default {
        if new.options.is_empty() {
            return Err(Error::DefaultWithoutOptions(default.to_owned()));
        }
        if !seen.contains(default) {
            return Err(Error::DefaultNotOffered {
                default: default.to_owned(),
                offered: seen.into_iter().collect::<Vec<_>>().join(", "),
            });
        }
    }
    if let Some(after) = new.default_after {
        if new.default.is_none() {
            return Err(Error::DefaultAfterWithoutDefault);
        }
        if millis(after) <= 0 {
            return Err(Error::DefaultAfterNoTime(after));
        }
    }
    Ok(())
}

pub fn check_resolution(
    conn: &Connection,
    reference: &QuestionRef,
    how: Resolved,
    (key, note): (Option<&str>, &str),
) -> Result<Question, Error> {
    if note.is_empty() {
        return Err(Error::EmptyResolutionNote(match how {
            Resolved::Answered => "answering",
            Resolved::Withdrawn => "withdrawing",
            Resolved::Defaulted => "taking the default of",
        }));
    }
    let question = load_question(conn, reference)?;
    if let Some(first) = question.resolution_text() {
        return Err(Error::AlreadyResolved {
            question: question.reference(),
            title: question.title,
            first,
        });
    }
    if how != Resolved::Withdrawn {
        check_key(&question, key)?;
    }
    Ok(question)
}

fn check_key(question: &Question, key: Option<&str>) -> Result<(), Error> {
    match (key, question.options.is_empty()) {
        (None, true) => Ok(()),
        (None, false) => Err(Error::AnswerNeedsKey {
            question: question.reference(),
            title: question.title.clone(),
            offered: question.keys(),
        }),
        (Some(key), true) => Err(Error::KeyWithoutOptions {
            question: question.reference(),
            title: question.title.clone(),
            key: key.to_owned(),
        }),
        (Some(key), false) if question.option(key).is_none() => Err(Error::KeyNotOffered {
            question: question.reference(),
            title: question.title.clone(),
            key: key.to_owned(),
            offered: question.keys(),
        }),
        (Some(_), false) => Ok(()),
    }
}

fn stuck_askers(conn: &Connection, question: QuestionId) -> Result<Vec<Unit>, Error> {
    let ids: Vec<i64> = conn
        .prepare_cached(
            "SELECT id FROM unit WHERE state = 'stuck' AND id IN (
               SELECT effect.unit FROM asked JOIN effect ON effect.id = asked.effect WHERE asked.question = ?1
               UNION SELECT asked_by_unit FROM question WHERE id = ?1
             ) ORDER BY id",
        )?
        .query_map(params![question.0], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    ids.into_iter().map(|id| load(conn, UnitId(id))).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "asked", rename_all = "snake_case")]
pub enum Asked {
    New(Question),
    AlreadyOpen {
        question: Question,
        took_default_before: Option<TakesDefault>,
    },
}

impl Asked {
    pub fn question(&self) -> &Question {
        match self {
            Asked::New(question) | Asked::AlreadyOpen { question, .. } => question,
        }
    }
}

pub fn plain_question(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '?' | '.' | '!' | ':'))
        .to_lowercase()
}

pub fn same_question(one: &str, other: &str) -> bool {
    plain_question(one) == plain_question(other)
}

pub fn ask_in_session(
    conn: &Connection,
    effect: i64,
    new: &NewQuestion<'_>,
    now: Timestamp,
) -> Result<Asked, Error> {
    let open: Vec<QuestionRow> = conn
        .prepare_cached(&format!(
            "SELECT {QUESTION_COLUMNS} FROM question WHERE resolved_at IS NULL ORDER BY id"
        ))?
        .query_map([], QuestionRow::read)?
        .collect::<Result<_, _>>()?;
    let mut matching = None;
    for row in open {
        let question = row.into_question()?;
        if same_question(&question.title, new.title) {
            matching = Some(question);
            break;
        }
    }
    let asked = match matching {
        Some(open) => Asked::AlreadyOpen {
            question: keep_the_most_careful_time(conn, &open, new)?,
            took_default_before: open.takes_default,
        },
        None => Asked::New(insert_question(conn, new, now)?),
    };
    conn.execute(
        "INSERT OR IGNORE INTO asked (effect, question) VALUES (?1, ?2)",
        params![effect, asked.question().id.0],
    )?;
    Ok(asked)
}

pub fn asked_in(conn: &Connection, effect: i64) -> Result<Vec<QuestionId>, Error> {
    let ids: Vec<i64> = conn
        .prepare_cached("SELECT question FROM asked WHERE effect = ?1 ORDER BY rowid")?
        .query_map(params![effect], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids.into_iter().map(QuestionId).collect())
}

pub(crate) fn open_questions_of(conn: &Connection, unit: UnitId) -> Result<Vec<Question>, Error> {
    let rows: Vec<QuestionRow> = conn
        .prepare_cached(&format!(
            "SELECT {QUESTION_COLUMNS} FROM question
             WHERE question.resolved_at IS NULL AND (
                 question.asked_by_unit = ?1
                 OR question.id IN (SELECT on_question FROM need WHERE unit = ?1)
                 OR question.id IN (
                     SELECT asked.question FROM effect JOIN asked ON asked.effect = effect.id
                     WHERE effect.unit = ?1
                 )
             )
             ORDER BY question.id"
        ))?
        .query_map(params![unit.0], QuestionRow::read)?
        .collect::<Result<_, _>>()?;
    rows.into_iter().map(QuestionRow::into_question).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sought(Vec<String>);

impl Sought {
    pub fn new(words: &str) -> Sought {
        Sought(
            words
                .split(|c: char| !c.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(str::to_lowercase)
                .collect(),
        )
    }

    pub fn count_in(&self, text: &str) -> usize {
        let text = text.to_lowercase();
        let said: BTreeSet<&str> = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        self.0
            .iter()
            .filter(|word| said.contains(word.as_str()))
            .count()
    }
}

pub fn past_answers(conn: &Connection, words: &str) -> Result<Vec<Question>, Error> {
    let sought = Sought::new(words);
    let rows: Vec<QuestionRow> = conn
        .prepare_cached(&format!(
            "SELECT {QUESTION_COLUMNS} FROM question WHERE resolved_at IS NOT NULL ORDER BY resolved_at DESC, id DESC"
        ))?
        .query_map([], QuestionRow::read)?
        .collect::<Result<_, _>>()?;
    let mut found = Vec::new();
    for row in rows {
        let question = row.into_question()?;
        let note = match &question.resolution {
            Some(
                Resolution::Answered { note, .. }
                | Resolution::Withdrawn { note, .. }
                | Resolution::Defaulted { note, .. },
            ) => note.as_str(),
            None => "",
        };
        let text = format!("{} {} {note}", question.title, question.detail);
        let matched = sought.count_in(&text);
        if matched > 0 {
            found.push((matched, question));
        }
    }
    found.sort_by_key(|(matched, _)| std::cmp::Reverse(*matched));
    Ok(found.into_iter().map(|(_, question)| question).collect())
}

fn released_by(
    conn: &Connection,
    question: QuestionId,
    now: Timestamp,
) -> Result<Vec<Unit>, Error> {
    let ids: Vec<i64> = conn
        .prepare_cached(&format!(
            "SELECT id FROM unit WHERE {CLAIMABLE}
             AND id IN (SELECT unit FROM need WHERE on_question = :question) ORDER BY id"
        ))?
        .query_map(
            named_params! {":question": question.0, ":now": now.as_millisecond()},
            |row| row.get(0),
        )?
        .collect::<Result<_, _>>()?;
    ids.into_iter().map(|id| load(conn, UnitId(id))).collect()
}

pub(crate) fn open_questions_waited_on(
    conn: &Connection,
    only: &str,
    not: &str,
) -> Result<Vec<Asking>, Error> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT DISTINCT question.id, question.name, question.title,
                    CASE WHEN question.asked_you = 0 THEN question.recipient END
             FROM need JOIN question ON question.id = need.on_question
             JOIN unit ON unit.id = need.unit
             WHERE question.resolved_at IS NULL AND unit.state = 'queued'
               AND unit.id IN (SELECT id FROM unit WHERE {TAKEN})
             ORDER BY question.id"
        ))?
        .query_map(named_params! {":only": only, ":not": not}, |row| {
            let name: Option<String> = row.get(1)?;
            Ok(Asking {
                question: question_ref(QuestionId(row.get(0)?), name.as_deref()),
                title: row.get(2)?,
                asked_of_other: row.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

pub(crate) fn question_id(
    conn: &Connection,
    reference: &QuestionRef,
) -> Result<Option<QuestionId>, Error> {
    let found = match reference {
        QuestionRef::Id(id) => conn
            .prepare_cached("SELECT id FROM question WHERE id = ?1")?
            .query_row(params![id.0], |row| row.get(0))
            .optional()?,
        QuestionRef::Name(name) => conn
            .prepare_cached("SELECT id FROM question WHERE name = ?1")?
            .query_row(params![name], |row| row.get(0))
            .optional()?,
    };
    Ok(found.map(QuestionId))
}

pub fn load_question(conn: &Connection, reference: &QuestionRef) -> Result<Question, Error> {
    let id =
        question_id(conn, reference)?.ok_or_else(|| Error::NoSuchQuestion(reference.clone()))?;
    conn.prepare_cached(&format!(
        "SELECT {QUESTION_COLUMNS} FROM question WHERE id = ?1"
    ))?
    .query_row(params![id.0], QuestionRow::read)?
    .into_question()
}

struct QuestionRow {
    id: i64,
    name: Option<String>,
    title: String,
    detail: String,
    options: String,
    default: Option<String>,
    asked_by_unit: Option<i64>,
    asked_by_attempt: Option<u32>,
    created_at: i64,
    resolved_at: Option<i64>,
    resolution: Option<String>,
    chosen: Option<String>,
    note: Option<String>,
    default_after_ms: Option<i64>,
    waited_ms: i64,
    waiting: i64,
    github: Option<String>,
}

impl QuestionRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<QuestionRow> {
        Ok(QuestionRow {
            id: row.get(0)?,
            name: row.get(1)?,
            title: row.get(2)?,
            detail: row.get(3)?,
            options: row.get(4)?,
            default: row.get(5)?,
            asked_by_unit: row.get(6)?,
            asked_by_attempt: row.get(7)?,
            created_at: row.get(8)?,
            resolved_at: row.get(9)?,
            resolution: row.get(10)?,
            chosen: row.get(11)?,
            note: row.get(12)?,
            default_after_ms: row.get(13)?,
            waited_ms: row.get(14)?,
            waiting: row.get(15)?,
            github: row.get(16)?,
        })
    }

    fn into_question(self) -> Result<Question, Error> {
        let id = QuestionId(self.id);
        let corrupt =
            |column: &'static str, value: String| Error::CorruptQuestion { id, column, value };
        let at = |column, ms: i64| {
            Timestamp::from_millisecond(ms).map_err(|_| corrupt(column, ms.to_string()))
        };
        let options: Vec<QuestionOption> = serde_json::from_str(&self.options)
            .map_err(|_| corrupt("options", self.options.clone()))?;
        let resolution = match (self.resolved_at, &self.resolution, &self.note) {
            (None, None, None) => None,
            (Some(ms), Some(how), Some(note)) => Some(match resolved(id, how)? {
                Resolved::Answered => Resolution::Answered {
                    github: self
                        .github
                        .as_deref()
                        .map(serde_json::from_str)
                        .transpose()?,
                    at: at("resolved_at", ms)?,
                    chosen: self.chosen.clone(),
                    note: note.clone(),
                },
                Resolved::Withdrawn => Resolution::Withdrawn {
                    at: at("resolved_at", ms)?,
                    note: note.clone(),
                },
                Resolved::Defaulted => Resolution::Defaulted {
                    at: at("resolved_at", ms)?,
                    chosen: self
                        .chosen
                        .clone()
                        .ok_or_else(|| corrupt("chosen", String::from("NULL")))?,
                    note: note.clone(),
                },
            }),
            (resolved_at, _, _) => {
                return Err(corrupt(
                    "resolved_at",
                    resolved_at.map_or_else(|| String::from("NULL"), |ms| ms.to_string()),
                ));
            }
        };
        let asked_by = match (self.asked_by_unit, self.asked_by_attempt) {
            (Some(unit), Some(attempt)) => Some(AskedBy {
                unit: UnitId(unit),
                attempt,
            }),
            _ => None,
        };
        let takes_default = match (&resolution, &self.default, self.default_after_ms) {
            (None, Some(key), Some(after)) => Some(TakesDefault {
                key: key.clone(),
                after: SignedDuration::from_millis(after),
                waited: SignedDuration::from_millis(self.waited_ms),
            }),
            _ => None,
        };
        Ok(Question {
            id,
            takes_default,
            created_at: at("created_at", self.created_at)?,
            waiting: u32::try_from(self.waiting)
                .map_err(|_| corrupt("waiting", self.waiting.to_string()))?,
            name: self.name,
            title: self.title,
            detail: self.detail,
            options,
            default: self.default,
            asked_by,
            resolution,
        })
    }
}
