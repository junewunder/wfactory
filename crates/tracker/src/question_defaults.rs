use jiff::{SignedDuration, Timestamp};
use machines::question::Event;
use rusqlite::{Connection, params};

use crate::questions::{load_question, log_resolved, millis, settle};
use crate::{
    Asked, Error, FACTORY_ACTOR, NewQuestion, Question, QuestionId, QuestionRef, Settled,
    TakesDefault, Tracker,
};

fn questions_with_a_time(conn: &Connection) -> Result<Vec<Question>, Error> {
    let ids: Vec<i64> = conn
        .prepare_cached(
            "SELECT id FROM question WHERE resolved_at IS NULL AND default_after_ms IS NOT NULL ORDER BY id",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    ids.into_iter()
        .map(|id| load_question(conn, &QuestionRef::Id(QuestionId(id))))
        .collect()
}

fn set_time(
    conn: &Connection,
    question: QuestionId,
    after: Option<SignedDuration>,
) -> Result<(), Error> {
    conn.execute(
        "UPDATE question SET default_after_ms = ?2 WHERE id = ?1",
        params![question.0, after.map(millis)],
    )?;
    Ok(())
}

pub(crate) fn keep_the_most_careful_time(
    conn: &Connection,
    open: &Question,
    asked_again: &NewQuestion<'_>,
) -> Result<Question, Error> {
    let Some(takes) = &open.takes_default else {
        return Ok(open.clone());
    };
    let both_allow = asked_again
        .default_after
        .filter(|_| asked_again.default == Some(takes.key.as_str()))
        .map(|after| after.max(takes.after));
    if both_allow != Some(takes.after) {
        set_time(conn, open.id, both_allow)?;
    }
    load_question(conn, &QuestionRef::Id(open.id))
}

fn log_time_changed(
    question: QuestionId,
    before: Option<&TakesDefault>,
    after: Option<SignedDuration>,
    set_by: &'static str,
) {
    tracing::info!(
        name: "question.default_time_changed",
        question = question.0,
        before_ms = before.map(|takes| millis(takes.after)),
        after_ms = after.map(millis),
        set_by,
        "question.default_time_changed: a more careful time replaces the one the question had"
    );
}

pub fn log_time_changed_by_asker(asked: &Asked) {
    let Asked::AlreadyOpen {
        question,
        took_default_before,
    } = asked
    else {
        return;
    };
    let after = question.takes_default.as_ref().map(|takes| takes.after);
    if took_default_before.as_ref().map(|takes| takes.after) != after {
        log_time_changed(
            question.id,
            took_default_before.as_ref(),
            after,
            "another asker",
        );
    }
}

impl Tracker<'_> {
    pub fn time_left_before_a_default(&self) -> Result<Option<SignedDuration>, Error> {
        Ok(questions_with_a_time(self.store.sql()?)?
            .iter()
            .filter_map(|question| question.takes_default.as_ref())
            .map(|takes| takes.left())
            .min())
    }

    pub fn hold_defaults_to(&mut self, shortest: Option<SignedDuration>) -> Result<(), Error> {
        let not_held = |question: &Question| {
            question
                .takes_default
                .as_ref()
                .is_some_and(|takes| shortest.is_none_or(|shortest| takes.after < shortest))
        };
        if !questions_with_a_time(self.store.sql()?)?
            .iter()
            .any(not_held)
        {
            return Ok(());
        }
        let change = self.begin()?;
        let changed: Vec<Question> = questions_with_a_time(change.sql())?
            .into_iter()
            .filter(not_held)
            .collect();
        for question in &changed {
            set_time(change.sql(), question.id, shortest)?;
        }
        change.commit()?;
        for question in changed {
            log_time_changed(
                question.id,
                question.takes_default.as_ref(),
                shortest,
                "the factory's setting",
            );
        }
        Ok(())
    }

    pub fn count_towards_defaults(
        &mut self,
        waited: SignedDuration,
        now: Timestamp,
    ) -> Result<Vec<Settled>, Error> {
        let mut change = self.begin()?;
        let mut taken = Vec::new();
        for question in questions_with_a_time(change.sql())? {
            let since_asked = now.duration_since(question.created_at);
            let waited = waited.min(since_asked).max(SignedDuration::ZERO);
            change.sql().execute(
                "UPDATE question SET waited_ms = waited_ms + ?2 WHERE id = ?1",
                params![question.id.0, millis(waited)],
            )?;
            let Some(takes) = question
                .takes_default
                .as_ref()
                .filter(|takes| takes.left() <= waited)
            else {
                continue;
            };
            let note = format!(
                "the factory chose it because nobody answered within {:#}",
                takes.after
            );
            taken.push(settle(
                &mut change,
                &question,
                (Event::NobodyAnswered, FACTORY_ACTOR),
                (Some(&takes.key), &note),
                None,
                now,
            )?);
        }
        change.commit()?;
        for settled in &taken {
            log_resolved(settled, FACTORY_ACTOR);
        }
        Ok(taken)
    }
}
