use std::collections::BTreeSet;

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};

use crate::needs::{CLAIMABLE, insert_need, resolved};
use crate::types::question_ref;
use crate::{
    Answer, AskedBy, Asking, Error, NewQuestion, On, Question, QuestionId, QuestionOption,
    QuestionRef, Reply, Resolution, Resolved, Settled, TAKEN, Task, TaskId, Tracker, is_option_key,
    is_question_name, load,
};

const QUESTION_COLUMNS: &str = "question.id, question.name, question.title, question.detail, question.options, question.default_option, question.asked_by_task, question.asked_by_attempt, question.created_at, question.resolved_at, question.resolution, question.chosen, question.note,
  CASE WHEN question.resolved_at IS NULL THEN (
    SELECT count(*) FROM need JOIN task ON task.id = need.task
    WHERE need.on_question = question.id AND task.state NOT IN ('done', 'dropped')
  ) ELSE 0 END";

impl Tracker<'_> {
    pub fn add_question(
        &mut self,
        new: &NewQuestion<'_>,
        now: Timestamp,
    ) -> Result<Question, Error> {
        check_new(new)?;
        let change = self.begin()?;
        if let Some(name) = new.name
            && question_id(change.sql(), &QuestionRef::Name(name.to_owned()))?.is_some()
        {
            return Err(Error::QuestionExists(name.to_owned()));
        }
        let options =
            serde_json::to_string(new.options).map_err(|error| Error::CorruptQuestion {
                id: QuestionId(0),
                column: "options",
                value: error.to_string(),
            })?;
        change.sql().execute(
            "INSERT INTO question (name, title, detail, options, default_option, asked_by_task, asked_by_attempt, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                new.name,
                new.title,
                new.detail,
                options,
                new.default,
                new.asked_by.map(|asked| asked.task.0),
                new.asked_by.map(|asked| asked.attempt),
                now.as_millisecond()
            ],
        )?;
        let id = QuestionId(change.sql().last_insert_rowid());
        let reference = question_ref(id, new.name);
        for task in new.blocks {
            insert_need(change.sql(), *task, &On::Question(reference.clone()))?;
        }
        let question = load_question(change.sql(), &QuestionRef::Id(id))?;
        change.commit()?;
        tracing::info!(
            name: "question.added",
            question = id.0,
            reference = %reference,
            title = new.title,
            options = question.keys(),
            asked_by_task = new.asked_by.map(|asked| asked.task.0),
            asked_by_attempt = new.asked_by.map(|asked| asked.attempt),
            "question.added"
        );
        for task in new.blocks {
            tracing::info!(name: "need.added", task = task.0, on = %reference, "need.added");
        }
        Ok(question)
    }

    pub fn answer(
        &mut self,
        question: &QuestionRef,
        key: Option<&str>,
        note: &str,
        now: Timestamp,
    ) -> Result<Settled, Error> {
        self.resolve(question, Resolved::Answered, key, note, now)
    }

    pub fn withdraw(
        &mut self,
        question: &QuestionRef,
        note: &str,
        now: Timestamp,
    ) -> Result<Settled, Error> {
        self.resolve(question, Resolved::Withdrawn, None, note, now)
    }

    fn resolve(
        &mut self,
        reference: &QuestionRef,
        how: Resolved,
        key: Option<&str>,
        note: &str,
        now: Timestamp,
    ) -> Result<Settled, Error> {
        if note.is_empty() {
            return Err(Error::EmptyResolutionNote(match how {
                Resolved::Answered => "answering",
                Resolved::Withdrawn => "withdrawing",
            }));
        }
        let change = self.begin()?;
        let before = load_question(change.sql(), reference)?;
        if let Some(first) = before.resolution_text() {
            return Err(Error::AlreadyResolved {
                question: before.reference(),
                title: before.title,
                first,
            });
        }
        check_key(&before, key)?;
        change.sql().execute(
            "UPDATE question SET resolved_at = ?1, resolution = ?2, chosen = ?3, note = ?4 WHERE id = ?5",
            params![now.as_millisecond(), how.to_string(), key, note, before.id.0],
        )?;
        let question = load_question(change.sql(), &QuestionRef::Id(before.id))?;
        let released = released_by(change.sql(), before.id)?;
        change.commit()?;
        tracing::info!(
            name: "question.resolved",
            question = question.id.0,
            reference = %question.reference(),
            resolution = %how,
            chosen = key,
            note,
            released = released.iter().map(|task| task.id.to_string()).collect::<Vec<_>>().join(" "),
            "question.resolved"
        );
        Ok(Settled { question, released })
    }

    pub fn questions(&self) -> Result<Vec<Question>, Error> {
        let rows: Vec<QuestionRow> = self
            .store
            .sql()
            .prepare(&format!(
                "SELECT {QUESTION_COLUMNS} FROM question ORDER BY resolved_at IS NOT NULL, id"
            ))?
            .query_map([], QuestionRow::read)?
            .collect::<Result<_, _>>()?;
        rows.into_iter().map(QuestionRow::into_question).collect()
    }

    pub fn question(&self, reference: &QuestionRef) -> Result<(Question, Vec<Task>), Error> {
        let conn = self.store.sql();
        let question = load_question(conn, reference)?;
        let needing: Vec<i64> = conn
            .prepare("SELECT task FROM need WHERE on_question = ?1 ORDER BY task")?
            .query_map(params![question.id.0], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        let tasks = needing
            .into_iter()
            .map(|id| load(conn, TaskId(id)))
            .collect::<Result<_, _>>()?;
        Ok((question, tasks))
    }

    pub fn answers(&self, task: TaskId) -> Result<Vec<Answer>, Error> {
        answers(self.store.sql(), task)
    }
}

pub fn answers(conn: &Connection, task: TaskId) -> Result<Vec<Answer>, Error> {
    let rows: Vec<QuestionRow> = conn
        .prepare(&format!(
            "SELECT {QUESTION_COLUMNS} FROM need JOIN question ON question.id = need.on_question
             WHERE need.task = ?1 AND question.resolved_at IS NOT NULL ORDER BY need.id"
        ))?
        .query_map(params![task.0], QuestionRow::read)?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(QuestionRow::into_question)
        .filter_map(|question| question.map(answer_of).transpose())
        .collect()
}

fn answer_of(question: Question) -> Option<Answer> {
    let reply = match question.resolution.as_ref()? {
        Resolution::Answered { chosen, note, .. } => Reply::Answered {
            option: chosen
                .as_deref()
                .and_then(|key| question.option(key))
                .cloned(),
            note: note.clone(),
        },
        Resolution::Withdrawn { note, .. } => Reply::Withdrawn { note: note.clone() },
    };
    Some(Answer {
        question: question.id,
        title: question.title,
        reply,
    })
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
    Ok(())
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

fn released_by(conn: &Connection, question: QuestionId) -> Result<Vec<Task>, Error> {
    let ids: Vec<i64> = conn
        .prepare(&format!(
            "SELECT id FROM task WHERE {CLAIMABLE}
             AND id IN (SELECT task FROM need WHERE on_question = ?1) ORDER BY id"
        ))?
        .query_map(params![question.0], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    ids.into_iter().map(|id| load(conn, TaskId(id))).collect()
}

pub(crate) fn open_questions_waited_on(
    conn: &Connection,
    only: &str,
    not: &str,
) -> Result<Vec<Asking>, Error> {
    let rows: Vec<(i64, Option<String>, String)> = conn
        .prepare(&format!(
            "SELECT DISTINCT question.id, question.name, question.title
             FROM need JOIN question ON question.id = need.on_question
             JOIN task ON task.id = need.task
             WHERE question.resolved_at IS NULL AND task.state = 'queued'
               AND task.id IN (SELECT id FROM task WHERE {TAKEN})
             ORDER BY question.id"
        ))?
        .query_map(named_params! {":only": only, ":not": not}, |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .map(|(id, name, title)| Asking {
            question: question_ref(QuestionId(id), name.as_deref()),
            title,
        })
        .collect())
}

pub(crate) fn question_id(
    conn: &Connection,
    reference: &QuestionRef,
) -> Result<Option<QuestionId>, Error> {
    let found = match reference {
        QuestionRef::Id(id) => conn
            .query_row(
                "SELECT id FROM question WHERE id = ?1",
                params![id.0],
                |row| row.get(0),
            )
            .optional()?,
        QuestionRef::Name(name) => conn
            .query_row(
                "SELECT id FROM question WHERE name = ?1",
                params![name],
                |row| row.get(0),
            )
            .optional()?,
    };
    Ok(found.map(QuestionId))
}

fn load_question(conn: &Connection, reference: &QuestionRef) -> Result<Question, Error> {
    let id =
        question_id(conn, reference)?.ok_or_else(|| Error::NoSuchQuestion(reference.clone()))?;
    conn.query_row(
        &format!("SELECT {QUESTION_COLUMNS} FROM question WHERE id = ?1"),
        params![id.0],
        QuestionRow::read,
    )?
    .into_question()
}

struct QuestionRow {
    id: i64,
    name: Option<String>,
    title: String,
    detail: String,
    options: String,
    default: Option<String>,
    asked_by_task: Option<i64>,
    asked_by_attempt: Option<u32>,
    created_at: i64,
    resolved_at: Option<i64>,
    resolution: Option<String>,
    chosen: Option<String>,
    note: Option<String>,
    waiting: i64,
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
            asked_by_task: row.get(6)?,
            asked_by_attempt: row.get(7)?,
            created_at: row.get(8)?,
            resolved_at: row.get(9)?,
            resolution: row.get(10)?,
            chosen: row.get(11)?,
            note: row.get(12)?,
            waiting: row.get(13)?,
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
                    at: at("resolved_at", ms)?,
                    chosen: self.chosen.clone(),
                    note: note.clone(),
                },
                Resolved::Withdrawn => Resolution::Withdrawn {
                    at: at("resolved_at", ms)?,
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
        let asked_by = match (self.asked_by_task, self.asked_by_attempt) {
            (Some(task), Some(attempt)) => Some(AskedBy {
                task: TaskId(task),
                attempt,
            }),
            _ => None,
        };
        Ok(Question {
            id,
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
