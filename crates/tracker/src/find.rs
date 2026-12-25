use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use jiff::Timestamp;
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::Value;
use strum::{Display, EnumIter, EnumString, IntoEnumIterator};

use crate::{Error, Question, QuestionRef, Resolution, Tracker, UnitId, json_of, timestamp};

const SHORTEST_START_OF_A_WORD: usize = 3;
const SHOWN_BEFORE: usize = 40;
const SHOWN_FROM: usize = 100;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Display, EnumIter, EnumString, Serialize,
)]
#[strum(serialize_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Title,
    Key,
    Body,
    Report,
    Finding,
    Note,
    Question,
}

impl Place {
    pub fn plural(self) -> &'static str {
        match self {
            Place::Title => "titles",
            Place::Key => "keys",
            Place::Body => "bodies",
            Place::Report => "reports",
            Place::Finding => "review findings",
            Place::Note => "notes and reasons",
            Place::Question => "questions",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Where {
    #[serde(rename = "in")]
    pub place: Place,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
}

impl std::fmt::Display for Where {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.place, &self.of) {
            (Place::Report | Place::Finding, Some(step)) => write!(f, "{step} {}", self.place)?,
            (Place::Note, Some(event)) if *event != Event::Note.to_string() => {
                write!(f, "note of {event}")?
            }
            (Place::Question, Some(part)) => write!(f, "question {part}")?,
            (place, _) => write!(f, "{place}")?,
        }
        match self.attempt {
            Some(attempt) => write!(f, ", attempt {attempt}"),
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    Unit(UnitId),
    Question(#[serde(serialize_with = "crate::types::as_text")] QuestionRef),
}

impl std::fmt::Display for Subject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Subject::Unit(unit) => write!(f, "unit {unit}"),
            Subject::Question(question) => write!(f, "question {question}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    #[serde(flatten)]
    pub subject: Subject,
    pub title: String,
    pub state: String,
    pub created_at: Timestamp,
    pub words: Vec<String>,
    pub texts: usize,
    #[serde(flatten)]
    pub shown: Where,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Search {
    pub words: Vec<String>,
    #[serde(rename = "in")]
    pub places: Vec<Place>,
    pub units: usize,
    pub questions: usize,
    pub found: Vec<Found>,
}

impl Tracker<'_> {
    pub fn find(&self, words: &str, only: Option<Place>) -> Result<Search, Error> {
        let words = Words::of(words)?;
        let looks_in = |place: Place| only.is_none_or(|only| only == place);
        let conn = self.store.sql()?;
        let mut units = BTreeMap::new();
        if only != Some(Place::Question) {
            units = read_units(conn)?;
            for unit in units.values_mut() {
                unit.look(&words, looks_in);
            }
        }
        if looks_in(Place::Note) {
            look_in_notes(conn, &words, &mut units)?;
        }
        if looks_in(Place::Report) || looks_in(Place::Finding) {
            look_in_steps(conn, &words, looks_in, &mut units)?;
        }
        let questions = if looks_in(Place::Question) {
            self.questions()?
        } else {
            Vec::new()
        };
        let mut found: Vec<(i64, Found)> = units
            .iter()
            .filter_map(|(id, unit)| Some((*id, unit.found(UnitId(*id), &words)?)))
            .chain(
                questions
                    .iter()
                    .filter_map(|question| Some((question.id.0, question_with(question, &words)?))),
            )
            .collect();
        found.sort_by_key(|(id, found)| {
            Reverse((found.words.len(), found.created_at.as_millisecond(), *id))
        });
        Ok(Search {
            places: only.map_or_else(|| Place::iter().collect(), |only| vec![only]),
            units: units.len(),
            questions: questions.len(),
            found: found.into_iter().map(|(_, found)| found).collect(),
            words: words.0,
        })
    }
}

struct Words(Vec<String>);

impl Words {
    fn of(text: &str) -> Result<Words, Error> {
        let mut words: Vec<String> = Vec::new();
        for (_, word) in split(text) {
            let word = word.to_lowercase();
            if !words.contains(&word) {
                words.push(word);
            }
        }
        if words.is_empty() {
            return Err(Error::NoWordToFind(text.to_owned()));
        }
        Ok(Words(words))
    }

    fn first_in(&self, text: &str) -> BTreeMap<usize, usize> {
        let mut first = BTreeMap::new();
        for (at, said) in split(text) {
            for (index, word) in self.0.iter().enumerate() {
                if !first.contains_key(&index) && says(said, word) {
                    first.insert(index, at);
                }
            }
            if first.len() == self.0.len() {
                break;
            }
        }
        first
    }
}

fn split(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut rest = 0..text.len();
    std::iter::from_fn(move || {
        let left = &text[rest.clone()];
        let start = rest.start + left.find(char::is_alphanumeric)?;
        let end = text[start..]
            .find(|c: char| !c.is_alphanumeric())
            .map_or(text.len(), |length| start + length);
        rest.start = end;
        Some((start, &text[start..end]))
    })
}

fn says(said: &str, word: &str) -> bool {
    let mut said = said.chars().flat_map(char::to_lowercase);
    let mut length = 0;
    for letter in word.chars() {
        if said.next() != Some(letter) {
            return false;
        }
        length += 1;
    }
    length >= SHORTEST_START_OF_A_WORD || said.next().is_none()
}

fn around(text: &str, at: usize) -> String {
    let Range { start, end } = window(text, at);
    let piece = text[start..end]
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let before = if start > 0 { "…" } else { "" };
    let after = if end < text.len() { "…" } else { "" };
    format!("{before}{piece}{after}")
}

fn window(text: &str, at: usize) -> Range<usize> {
    let start = text[..at]
        .char_indices()
        .rev()
        .nth(SHOWN_BEFORE - 1)
        .map_or(0, |(start, _)| {
            text[start..at]
                .find(char::is_whitespace)
                .map_or(start, |space| start + space)
        });
    let end = text[at..]
        .char_indices()
        .nth(SHOWN_FROM)
        .map_or(text.len(), |(length, _)| {
            text[at..at + length]
                .rfind(char::is_whitespace)
                .map_or(at + length, |space| at + space)
        });
    start..end
}

#[derive(Default)]
struct Matches {
    words: BTreeSet<usize>,
    texts: usize,
    best: Option<Best>,
}

struct Best {
    words: usize,
    shown: Where,
    text: String,
}

impl Matches {
    fn look(&mut self, words: &Words, text: &str, shown: impl FnOnce() -> Where) {
        let first = words.first_in(text);
        let Some(at) = first.values().min() else {
            return;
        };
        self.texts += 1;
        self.words.extend(first.keys());
        let shown = shown();
        let better = self.best.as_ref().is_none_or(|best| {
            (first.len(), Reverse(shown.place)) >= (best.words, Reverse(best.shown.place))
        });
        if better {
            self.best = Some(Best {
                words: first.len(),
                shown,
                text: around(text, *at),
            });
        }
    }

    fn found(
        &self,
        words: &Words,
        subject: Subject,
        title: &str,
        state: &str,
        created_at: Timestamp,
    ) -> Option<Found> {
        let best = self.best.as_ref()?;
        Some(Found {
            subject,
            title: title.to_owned(),
            state: state.to_owned(),
            created_at,
            words: self
                .words
                .iter()
                .map(|index| words.0[*index].clone())
                .collect(),
            texts: self.texts,
            shown: best.shown.clone(),
            text: best.text.clone(),
        })
    }
}

struct SearchedUnit {
    title: String,
    body: String,
    key: Option<String>,
    state: String,
    created_at: Timestamp,
    matches: Matches,
}

impl SearchedUnit {
    fn look(&mut self, words: &Words, looks_in: impl Fn(Place) -> bool) {
        let texts = [
            (Place::Title, Some(self.title.as_str())),
            (Place::Key, self.key.as_deref()),
            (Place::Body, Some(self.body.as_str())),
        ];
        for (place, text) in texts {
            if let Some(text) = text.filter(|_| looks_in(place)) {
                self.matches.look(words, text, || Where {
                    place,
                    of: None,
                    attempt: None,
                });
            }
        }
    }

    fn found(&self, id: UnitId, words: &Words) -> Option<Found> {
        self.matches.found(
            words,
            Subject::Unit(id),
            &self.title,
            &self.state,
            self.created_at,
        )
    }
}

fn read_units(conn: &Connection) -> Result<BTreeMap<i64, SearchedUnit>, Error> {
    let mut query =
        conn.prepare_cached("SELECT id, title, body, key, state, created_at FROM unit")?;
    let mut rows = query.query([])?;
    let mut units = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        units.insert(
            id,
            SearchedUnit {
                title: row.get(1)?,
                body: row.get(2)?,
                key: row.get(3)?,
                state: row.get(4)?,
                created_at: timestamp(UnitId(id), "created_at", row.get(5)?)?,
                matches: Matches::default(),
            },
        );
    }
    Ok(units)
}

fn look_in_notes(
    conn: &Connection,
    words: &Words,
    units: &mut BTreeMap<i64, SearchedUnit>,
) -> Result<(), Error> {
    let mut query = conn.prepare_cached(
        "SELECT subject, event, note, json_extract(detail, '$.attempt') FROM transition
         WHERE machine = ?1 AND note != '' ORDER BY id",
    )?;
    let mut rows = query.query(params![State::NAME])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let Some(unit) = units.get_mut(&id) else {
            continue;
        };
        let event: String = row.get(1)?;
        let note: String = row.get(2)?;
        let attempt: Option<u32> = row.get(3)?;
        unit.matches.look(words, &note, || Where {
            place: Place::Note,
            of: Some(event),
            attempt: attempt.filter(|attempt| *attempt > 0),
        });
    }
    Ok(())
}

fn look_in_steps(
    conn: &Connection,
    words: &Words,
    looks_in: impl Fn(Place) -> bool,
    units: &mut BTreeMap<i64, SearchedUnit>,
) -> Result<(), Error> {
    let mut query = conn.prepare_cached(
        "SELECT unit, kind, attempt, result FROM effect
         WHERE kind IN ('session', 'review') AND result IS NOT NULL ORDER BY id",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let Some(unit) = units.get_mut(&id) else {
            continue;
        };
        let step: String = row.get(1)?;
        let attempt: u32 = row.get(2)?;
        let result: String = row.get(3)?;
        let result = json_of(UnitId(id), "effect.result", &result)?;
        for (place, text) in handed_in(&result) {
            if looks_in(place) {
                unit.matches.look(words, text, || Where {
                    place,
                    of: Some(step.clone()),
                    attempt: Some(attempt),
                });
            }
        }
    }
    Ok(())
}

fn handed_in(result: &Value) -> Vec<(Place, &str)> {
    let ended = result["said"].as_str().or(result["reviewed"].as_str());
    let said = match ended {
        Some("done" | "waits" | "pass") => Some((Place::Report, "report")),
        Some("cant" | "hands_back" | "another_approach") => Some((Place::Report, "why")),
        Some("needs") => Some((Place::Report, "question")),
        Some("fix") => Some((Place::Finding, "findings")),
        _ => None,
    };
    let set_aside = result["set_aside"].as_array().into_iter().flatten();
    said.and_then(|(place, field)| Some((place, result[field].as_str()?)))
        .into_iter()
        .chain(set_aside.filter_map(|finding| Some((Place::Finding, finding.as_str()?))))
        .collect()
}

fn question_with(question: &Question, words: &Words) -> Option<Found> {
    let mut matches = Matches::default();
    let mut look = |part: &str, text: &str| {
        matches.look(words, text, || Where {
            place: Place::Question,
            of: Some(part.to_owned()),
            attempt: None,
        });
    };
    let (state, answer) = match &question.resolution {
        None => (String::from("open"), None),
        Some(
            resolution @ (Resolution::Answered { note, .. }
            | Resolution::Withdrawn { note, .. }
            | Resolution::Defaulted { note, .. }),
        ) => (resolution.resolved().to_string(), Some(note)),
    };
    if let Some(note) = answer {
        look("answer", note);
    }
    for option in &question.options {
        look("option", &option.to_string());
    }
    look("detail", &question.detail);
    if let Some(name) = &question.name {
        look("name", name);
    }
    look("title", &question.title);
    matches.found(
        words,
        Subject::Question(question.reference()),
        &question.title,
        &state,
        question.created_at,
    )
}
