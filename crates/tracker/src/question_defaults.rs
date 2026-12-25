use jiff::{SignedDuration, Timestamp};
use machines::question::Event;
use rusqlite::{Connection, params};

use crate::questions::{load_question, log_resolved, millis, settle};
use crate::{Error, FACTORY_ACTOR, Question, QuestionId, QuestionRef, Settled, Tracker};

fn questions_with_a_time(conn: &Connection) -> Result<Vec<Question>, Error> {
    let ids: Vec<i64> = conn
        .prepare(
            "SELECT id FROM question WHERE resolved_at IS NULL AND default_after_ms IS NOT NULL ORDER BY id",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    ids.into_iter()
        .map(|id| load_question(conn, &QuestionRef::Id(QuestionId(id))))
        .collect()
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
            change.sql().execute(
                "UPDATE question SET default_after_ms = ?2 WHERE id = ?1",
                params![question.id.0, shortest.map(millis)],
            )?;
        }
        change.commit()?;
        for question in changed {
            tracing::info!(
                name: "question.default_time_changed",
                question = question.id.0,
                before_ms = question.takes_default.map(|takes| millis(takes.after)),
                after_ms = shortest.map(millis),
                "question.default_time_changed: the factory's own setting replaces the time the question was asked with"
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
