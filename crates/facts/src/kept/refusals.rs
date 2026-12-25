use std::collections::HashMap;
use std::path::Path;

use jiff::Timestamp;
use machines::Machine;
use machines::message::{Event, State};
use serde_json::Value;
use store::Store;
use tracker::{MessageId, Messages, REFUSAL_FORGOTTEN, units_whose_questions_it_tells};

use super::launches::OfWhom;
use super::logged_words::{of_whom, together};
use super::whose::Whose;
use super::{Goes, Held, Opened, Place, open};

pub const REFUSALS: Place = Place {
    name: "refused-messages",
    path: wf::DATABASE_FILE,
    holds: "why the factory's sender refused a message about a question of a unit's session, by itself or among those held in quiet hours, which may repeat the message",
    typed_by_a_person: false,
    count,
    remove,
};

const MESSAGES: &str = "operator_message";
const LINES: &str = "SELECT id, line, created_at FROM state.operator_message";

pub(super) struct Asked {
    pub by_units: Vec<i64>,
    pub told_at: Timestamp,
}

pub(super) fn tells_why_refused(fields: &Value) -> bool {
    let is = |field: &str, wanted: &str| fields.get(field).is_some_and(|found| found == wanted);
    is("machine", State::NAME) && is("event", Event::Fail.into())
}

pub(super) fn asked(opened: &Opened) -> anyhow::Result<HashMap<i64, Asked>> {
    let mut asked = HashMap::new();
    if !opened.store_has(MESSAGES)? {
        return Ok(asked);
    }
    for row in opened.reader.query(LINES)?.rows {
        let [Value::Number(id), Value::String(line), Value::Number(at)] = row.as_slice() else {
            continue;
        };
        let units = units_whose_questions_it_tells(line);
        if units.is_empty() {
            continue;
        }
        if let Some((id, at)) = id.as_i64().zip(at.as_i64()) {
            let told_at = Timestamp::from_millisecond(at)?;
            let by_units = units.iter().map(|unit| unit.0).collect();
            asked.insert(id, Asked { by_units, told_at });
        }
    }
    Ok(asked)
}

fn refusals_wanted() -> String {
    format!(
        "SELECT message.id,
           sum(octet_length(refused.note)) + octet_length(message.last_why)
         FROM state.operator_message AS message JOIN state.transition AS refused
           ON refused.machine = '{}' AND refused.subject = message.id AND refused.event = '{}'
         WHERE refused.note NOT IN ('', '{REFUSAL_FORGOTTEN}')
         GROUP BY message.id",
        State::NAME,
        Event::Fail
    )
}

fn refusals(state_dir: &Path) -> anyhow::Result<Vec<(MessageId, Held)>> {
    let Some(opened) = open(state_dir)? else {
        return Ok(Vec::new());
    };
    let asked = asked(&opened)?;
    if asked.is_empty() {
        return Ok(Vec::new());
    }
    let whose = Whose::read(&opened)?;
    let mut refusals = Vec::new();
    for row in opened.reader.query(&refusals_wanted())?.rows {
        let numbers: Vec<i64> = row.iter().filter_map(Value::as_i64).collect();
        let [message, bytes] = numbers[..] else {
            anyhow::bail!("expected the id and size of a refused message");
        };
        let Some(Asked { by_units, told_at }) = asked.get(&message) else {
            continue;
        };
        let mut bytes = u64::try_from(bytes)?;
        for unit in by_units {
            if !whose.a_session_ran_for(*unit) {
                continue;
            }
            let held = Held {
                sessions: whose.of_unit(*unit),
                unit: Some(*unit),
                first: Some(*told_at),
                last: Some(*told_at),
                bytes: std::mem::take(&mut bytes),
                whole_file: None,
            };
            refusals.push((MessageId(message), held));
        }
    }
    Ok(refusals)
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let refusals = refusals(state_dir)?;
    Ok(together(refusals.into_iter().map(|(_, held)| held)))
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    let refusals = refusals(state_dir)?;
    let whole = together(refusals.iter().map(|(_, held)| held.clone()));
    let going: Vec<OfWhom> = whole
        .iter()
        .filter(|held| goes(held))
        .map(of_whom)
        .collect();
    let messages: Vec<MessageId> = refusals
        .iter()
        .filter(|(_, held)| going.contains(&of_whom(held)))
        .map(|(message, _)| *message)
        .collect();
    if messages.is_empty() {
        return Ok(());
    }
    let mut store =
        Store::open_as_it_stands(&state_dir.join(wf::DATABASE_FILE), uuid::Uuid::nil())?;
    Ok(Messages::new(&mut store).forget_why_refused(&messages)?)
}
