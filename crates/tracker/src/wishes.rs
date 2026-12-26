use std::collections::BTreeMap;

use jiff::Timestamp;
use machines::Machine;
use machines::wish::{Event, State};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use store::Change;

use crate::latest_moves::latest_moves;
use crate::{Error, Tracker, UnitId, load};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiledAs {
    pub key: String,
    pub shown: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wish {
    subject: i64,
    pub state: State,
    pub session: String,
    pub asked: String,
    pub filed: Option<FiledAs>,
}

#[derive(Serialize, Deserialize)]
struct Detail {
    session: String,
    asked: String,
    #[serde(flatten)]
    filed: Option<FiledAs>,
}

impl Wish {
    fn moves(&self, change: &mut Change<'_>, event: Event, now: Timestamp) -> Result<(), Error> {
        change.transition(
            self.subject,
            self.state,
            event,
            &self.session,
            "",
            serde_json::to_value(Detail {
                session: self.session.clone(),
                asked: self.asked.clone(),
                filed: self.filed.clone(),
            })?,
            now,
        )?;
        Ok(())
    }

    fn is_filed_under(&self, key: &str) -> bool {
        self.filed.as_ref().is_some_and(|filed| filed.key == key)
    }
}

fn wishes(conn: &Connection) -> Result<Vec<Wish>, Error> {
    latest_moves(conn, State::NAME)?
        .into_iter()
        .map(|moved| {
            let Detail {
                session,
                asked,
                filed,
            } = serde_json::from_str(&moved.detail)
                .map_err(|_| moved.unread("detail", &moved.detail))?;
            Ok(Wish {
                subject: moved.subject,
                state: moved.state()?,
                session,
                asked,
                filed,
            })
        })
        .collect()
}

pub(crate) fn opens_once_a_listing_offers_it(
    change: &mut Change<'_>,
    key: &str,
    holder: &str,
    now: Timestamp,
) -> Result<(), Error> {
    for wish in wishes(change.sql())? {
        if wish.state == State::KeptForItsSession
            && wish.is_filed_under(key)
            && wish.session != holder
        {
            wish.moves(change, Event::TakenFromAListing, now)?;
        }
    }
    Ok(())
}

pub(crate) fn kept_for(conn: &Connection, id: UnitId) -> Result<Option<String>, Error> {
    let Some(key) = load(conn, id)?.key else {
        return Ok(None);
    };
    Ok(wishes(conn)?
        .into_iter()
        .find(|wish| wish.state == State::KeptForItsSession && wish.is_filed_under(&key))
        .map(|wish| wish.session))
}

pub(crate) fn kept_for_their_sessions(
    conn: &Connection,
) -> Result<BTreeMap<UnitId, String>, Error> {
    let mut kept = BTreeMap::new();
    for wish in wishes(conn)? {
        let Some(filed) = wish
            .filed
            .filter(|_| wish.state == State::KeptForItsSession)
        else {
            continue;
        };
        let units: Vec<UnitId> = conn
            .prepare_cached("SELECT id FROM unit WHERE key = ?1")?
            .query_map([&filed.key], |row| row.get(0).map(UnitId))?
            .collect::<Result<_, _>>()?;
        kept.extend(units.into_iter().map(|unit| (unit, wish.session.clone())));
    }
    Ok(kept)
}

impl Tracker<'_> {
    pub fn wish_of(&self, session: &str, asked: &str) -> Result<Option<Wish>, Error> {
        Ok(wishes(self.store.sql()?)?
            .into_iter()
            .find(|wish| wish.session == session && wish.asked == asked))
    }

    pub fn is_a_wish_of(&self, session: &str, key: &str) -> Result<bool, Error> {
        Ok(wishes(self.store.sql()?)?
            .iter()
            .any(|wish| wish.session == session && wish.is_filed_under(key)))
    }

    pub fn kept_for_the_session_that_asked(&self, id: UnitId) -> Result<Option<String>, Error> {
        kept_for(self.store.sql()?, id)
    }

    pub fn kept_for_their_sessions(&self) -> Result<BTreeMap<UnitId, String>, Error> {
        kept_for_their_sessions(self.store.sql()?)
    }

    pub fn begin_to_file_a_wish(
        &mut self,
        session: &str,
        asked: &str,
        now: Timestamp,
    ) -> Result<(), Error> {
        let mut change = self.begin()?;
        let all = wishes(change.sql())?;
        let next = all.iter().map(|wish| wish.subject).max().unwrap_or(0) + 1;
        let wish = all
            .into_iter()
            .find(|wish| wish.session == session && wish.asked == asked)
            .unwrap_or_else(|| Wish {
                subject: next,
                state: State::INITIAL,
                session: session.to_owned(),
                asked: asked.to_owned(),
                filed: None,
            });
        wish.moves(&mut change, Event::File, now)?;
        change.commit()?;
        Ok(())
    }

    pub fn wish_is_filed(
        &mut self,
        session: &str,
        asked: &str,
        filed: &FiledAs,
        now: Timestamp,
    ) -> Result<(), Error> {
        let mut change = self.begin()?;
        let begun = wishes(change.sql())?
            .into_iter()
            .find(|wish| wish.session == session && wish.asked == asked)
            .ok_or_else(|| Error::WishNotBegun {
                key: filed.key.clone(),
            })?;
        let wish = Wish {
            filed: Some(filed.clone()),
            ..begun
        };
        wish.moves(&mut change, Event::Filed, now)?;
        change.commit()?;
        Ok(())
    }
}
