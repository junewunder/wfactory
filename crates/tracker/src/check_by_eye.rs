use jiff::Timestamp;
use machines::Machine;
use machines::check_by_eye::{Event, State};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::latest_moves::latest_moves;
use crate::{Error, Tracker};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedByEye {
    pub check: String,
    pub do_this: String,
    pub should_see: String,
    pub files_under: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsweredByEye {
    pub as_it_should_be: bool,
    pub said: String,
    pub at: Timestamp,
}

#[derive(Serialize, Deserialize)]
struct Detail {
    #[serde(flatten)]
    asked: AskedByEye,
    files: String,
}

struct Kept {
    subject: i64,
    state: State,
    asked: AskedByEye,
    said: String,
    at: Timestamp,
}

fn kept(conn: &Connection) -> Result<Vec<Kept>, Error> {
    latest_moves(conn, State::NAME)?
        .into_iter()
        .map(|moved| {
            let detail: Detail = serde_json::from_str(&moved.detail)
                .map_err(|_| moved.unread("detail", &moved.detail))?;
            Ok(Kept {
                subject: moved.subject,
                state: moved.state()?,
                asked: detail.asked,
                said: moved.note.clone(),
                at: moved.at()?,
            })
        })
        .collect()
}

impl Tracker<'_> {
    pub fn answered_by_eye(&self, asked: &AskedByEye) -> Result<Option<AnsweredByEye>, Error> {
        let answered = kept(self.store.sql()?)?
            .into_iter()
            .find(|kept| kept.asked == *asked);
        Ok(answered.and_then(|kept| {
            let as_it_should_be = match kept.state {
                State::WaitsForAPerson => return None,
                State::AsItShouldBe => true,
                State::NotAsItShouldBe => false,
            };
            Some(AnsweredByEye {
                as_it_should_be,
                said: kept.said,
                at: kept.at,
            })
        }))
    }

    pub fn answer_by_eye(
        &mut self,
        asked: AskedByEye,
        files: &str,
        answer: &AnsweredByEye,
    ) -> Result<(), Error> {
        let actor = self.acting.name().to_owned();
        let mut change = self.begin()?;
        let all = kept(change.sql())?;
        let before = all.iter().find(|kept| kept.asked == asked);
        let subject = match before {
            Some(kept) => kept.subject,
            None => all.iter().map(|kept| kept.subject).max().unwrap_or(0) + 1,
        };
        let event = if answer.as_it_should_be {
            Event::SeenRight
        } else {
            Event::SeenWrong
        };
        change.transition(
            subject,
            before.map_or(State::INITIAL, |kept| kept.state),
            event,
            &actor,
            &answer.said,
            serde_json::to_value(Detail {
                asked,
                files: files.to_owned(),
            })?,
            answer.at,
        )?;
        change.commit()?;
        Ok(())
    }
}
