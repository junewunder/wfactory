use std::collections::BTreeMap;

use jiff::Timestamp;
use machines::unit::State;
use rusqlite::Connection;
use serde::Serialize;

use crate::questions::open_questions_of;
use crate::waits::standing;
use crate::{Error, On, Question, Stands, UnitId, load, load_question, wait_of};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComeTo {
    pub unit: UnitId,
    pub title: String,
    #[serde(flatten)]
    pub stands: Stands,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
}

impl ComeTo {
    pub fn is_done(&self) -> bool {
        matches!(self.stands, Stands::Done { .. })
    }

    pub fn goes_on(&self) -> bool {
        !self.stands.ended() && !self.stands.stalled() && self.questions.is_empty()
    }
}

pub fn come_to(conn: &Connection, id: UnitId, now: Timestamp) -> Result<ComeTo, Error> {
    let stood = standing(conn, &On::Unit(id), now)?;
    let questions = if stood.stands.ended() {
        Vec::new()
    } else {
        questions_open_for(conn, id, now)?
    };
    Ok(ComeTo {
        unit: id,
        title: stood.title,
        stands: stood.stands,
        questions,
    })
}

fn questions_open_for(
    conn: &Connection,
    id: UnitId,
    now: Timestamp,
) -> Result<Vec<Question>, Error> {
    let mut open: BTreeMap<_, _> = open_questions_of(conn, id)?
        .into_iter()
        .map(|question| (question.id, question))
        .collect();
    if load(conn, id)?.state == State::Waiting
        && let Some(waiting) = wait_of(conn, id, now)?
    {
        for thing in waiting.things {
            if let On::Question(reference) = &thing.on
                && !thing.stands.ended()
            {
                let question = load_question(conn, reference)?;
                open.insert(question.id, question);
            }
        }
    }
    Ok(open.into_values().collect())
}
