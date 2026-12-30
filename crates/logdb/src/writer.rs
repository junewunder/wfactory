use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};

use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Map, Value};

use crate::{Error, Hides, left_out};

const MAX_BATCH: usize = 1024;

pub enum Message {
    SpanOpened {
        seq: u64,
        parent: Option<u64>,
        name: &'static str,
        target: &'static str,
        fields: Map<String, Value>,
        at: i64,
    },
    SpanRecorded {
        seq: u64,
        fields: Map<String, Value>,
    },
    SpanClosed {
        seq: u64,
        at: i64,
        busy_ns: i64,
        idle_ns: i64,
    },
    Event {
        at: i64,
        level: &'static str,
        target: &'static str,
        name: String,
        span: Option<u64>,
        fields: Map<String, Value>,
        to_hide_once_open: Option<Hides>,
    },
    Reached(Sender<()>),
    Flush,
}

impl Message {
    fn hide_what_was_held(&mut self) {
        if let Message::Event {
            fields,
            to_hide_once_open: Some(hides),
            ..
        } = self
        {
            hides.hide_in(fields);
        }
    }
}

pub fn run(
    mut conn: Connection,
    invocation: &str,
    receiver: &Receiver<Message>,
    on_failure: impl Fn(Error),
) {
    let mut spans: HashMap<u64, i64> = HashMap::new();
    while let Ok(first) = receiver.recv() {
        let mut batch = vec![first];
        while batch.len() < MAX_BATCH {
            match receiver.try_recv() {
                Ok(message) => batch.push(message),
                Err(_) => break,
            }
        }
        batch.iter_mut().for_each(Message::hide_what_was_held);
        let flush = batch
            .iter()
            .any(|message| matches!(message, Message::Flush));
        let told_when_written: Vec<Sender<()>> = batch
            .iter()
            .filter_map(|message| match message {
                Message::Reached(waiting) => Some(waiting.clone()),
                _ => None,
            })
            .collect();
        if let Err(error) = write(&mut conn, invocation, &mut spans, batch) {
            on_failure(error);
            return;
        }
        drop(told_when_written);
        if flush {
            let mut logged_while_hiding: Vec<Message> =
                receiver.try_iter().take(MAX_BATCH).collect();
            logged_while_hiding
                .iter_mut()
                .for_each(Message::hide_what_was_held);
            if !logged_while_hiding.is_empty()
                && let Err(error) = write(&mut conn, invocation, &mut spans, logged_while_hiding)
            {
                on_failure(error);
            }
            return;
        }
    }
}

fn write(
    conn: &mut Connection,
    invocation: &str,
    spans: &mut HashMap<u64, i64>,
    batch: Vec<Message>,
) -> Result<(), Error> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for message in batch {
        match message {
            Message::SpanOpened {
                seq,
                parent,
                name,
                target,
                fields,
                at,
            } => {
                tx.prepare_cached(
                    "INSERT INTO span (parent, invocation, name, target, fields, opened_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?
                .execute(params![
                    parent.and_then(|parent| spans.get(&parent).copied()),
                    invocation,
                    name,
                    target,
                    Value::Object(fields).to_string(),
                    at
                ])?;
                spans.insert(seq, tx.last_insert_rowid());
            }
            Message::SpanRecorded { seq, fields } => {
                if let Some(rowid) = spans.get(&seq) {
                    tx.prepare_cached(
                        "UPDATE span SET fields = json_patch(fields, ?1) WHERE id = ?2",
                    )?
                    .execute(params![Value::Object(fields).to_string(), rowid])?;
                }
            }
            Message::SpanClosed {
                seq,
                at,
                busy_ns,
                idle_ns,
            } => {
                if let Some(rowid) = spans.remove(&seq) {
                    tx.prepare_cached(
                        "UPDATE span SET closed_at = ?1, busy_ns = ?2, idle_ns = ?3 WHERE id = ?4",
                    )?
                    .execute(params![at, busy_ns, idle_ns, rowid])?;
                }
            }
            Message::Event {
                at,
                level,
                target,
                name,
                span,
                fields,
                to_hide_once_open: _,
            } => {
                if left_out::is_already_added(&tx, &name, &fields)? {
                    continue;
                }
                tx.prepare_cached(
                    "INSERT INTO event (at, level, target, name, span, invocation, fields)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?
                .execute(params![
                    at,
                    level,
                    target,
                    name,
                    span.and_then(|span| spans.get(&span).copied()),
                    invocation,
                    Value::Object(fields).to_string()
                ])?;
            }
            Message::Reached(_) | Message::Flush => {}
        }
    }
    tx.commit()?;
    Ok(())
}
