use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};
use store::Store;

use crate::message_about::About;
use crate::messages::MessageOption;
use crate::news::NewsKind;
use crate::{Error, QuestionId, QuestionRef, Tracker, is_option_key};

const READ_UP_TO_KEY: &str = "replies_read_up_to";
const ANSWERS: &str = "answer";
const CODE_LETTERS: usize = 32;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Replies {
    pub texts: Vec<String>,
    pub read_up_to: Option<String>,
}

#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error("it is not what a button of a message sends")]
    NotFromAButton,
    #[error("its code was made for no message")]
    CodeOfNoMessage,
    #[error("its code was made for another question")]
    CodeOfAnotherQuestion,
    #[error("the message its code was made for does not offer that option")]
    NotOffered,
    #[error("the question was settled before, and stays as it was")]
    SettledBefore,
}

struct Pressed<'a> {
    question: QuestionId,
    option: &'a str,
    code: &'a str,
}

impl<'a> Pressed<'a> {
    fn read(text: &'a str) -> Option<Pressed<'a>> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let [ANSWERS, question, option, code] = words[..] else {
            return None;
        };
        let is_a_code =
            code.len() == CODE_LETTERS && code.bytes().all(|byte| byte.is_ascii_hexdigit());
        (is_a_code && is_option_key(option)).then_some(Pressed {
            question: QuestionId(question.parse().ok()?),
            option,
            code,
        })
    }

    fn text(&self) -> String {
        let Pressed {
            question,
            option,
            code,
        } = self;
        format!("{ANSWERS} {question} {option} {code}")
    }
}

pub(crate) fn new_code(conn: &Connection) -> Result<String, Error> {
    Ok(conn.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))?)
}

pub(crate) fn reply_text(question: QuestionId, option: &str, code: &str) -> String {
    Pressed {
        question,
        option,
        code,
    }
    .text()
}

fn message_that_offers(
    conn: &Connection,
    pressed: &Pressed<'_>,
) -> Result<Result<i64, Refused>, Error> {
    let made_for: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT id, options, about FROM operator_message
             WHERE kind = ?1 AND about IS NOT NULL AND instr(options, ?2) > 0",
            params![NewsKind::QuestionAsked.name(), pressed.code],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((message, options, about)) = made_for else {
        return Ok(Err(Refused::CodeOfNoMessage));
    };
    let corrupt = |column, value| Error::CorruptMessage {
        id: message,
        column,
        value,
    };
    let about: About = serde_json::from_str(&about).map_err(|_| corrupt("about", about))?;
    if about.question != Some(pressed.question.0) {
        return Ok(Err(Refused::CodeOfAnotherQuestion));
    }
    let options: Vec<MessageOption> =
        serde_json::from_str(&options).map_err(|_| corrupt("options", options))?;
    let text = pressed.text();
    Ok(
        if options
            .iter()
            .any(|option| option.reply.as_ref() == Some(&text))
        {
            Ok(message)
        } else {
            Err(Refused::NotOffered)
        },
    )
}

fn take(store: &mut Store, text: &str, now: Timestamp) -> Result<(), Error> {
    let Some(pressed) = Pressed::read(text) else {
        log_refused(None, &Refused::NotFromAButton);
        return Ok(());
    };
    let message = match message_that_offers(store.sql()?, &pressed)? {
        Ok(message) => message,
        Err(why) => {
            log_refused(Some(&pressed), &why);
            return Ok(());
        }
    };
    let note = format!("answered from message {message}, with one of its buttons");
    let answered = Tracker::new(store).answer(
        &QuestionRef::Id(pressed.question),
        Some(pressed.option),
        &note,
        now,
    );
    match answered {
        Ok(_) => Ok(()),
        Err(Error::AlreadyResolved { .. }) => {
            log_refused(Some(&pressed), &Refused::SettledBefore);
            Ok(())
        }
        Err(other) => Err(other),
    }
}

fn log_refused(pressed: Option<&Pressed<'_>>, why: &Refused) {
    tracing::warn!(
        name: "reply.refused",
        question = pressed.map(|pressed| pressed.question.0),
        why = %why,
        "reply.refused"
    );
}

pub fn replies_read_up_to(conn: &Connection) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![READ_UP_TO_KEY],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn take_replies(store: &mut Store, replies: &Replies, now: Timestamp) -> Result<(), Error> {
    for text in &replies.texts {
        take(store, text, now)?;
    }
    if let Some(read_up_to) = &replies.read_up_to {
        let change = store.change()?;
        change.sql().execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![READ_UP_TO_KEY, read_up_to],
        )?;
        change.commit()?;
    }
    Ok(())
}
