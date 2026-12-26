use std::collections::BTreeMap;
use std::path::Path;

use jiff::Timestamp;
use serde_json::Value;

use super::whose::{Attempt, Whose, text};
use super::{Goes, Held, Place, open};
use crate::logged::from_micros;

pub const COPIED_CALLS: Place = Place {
    name: "copied-calls",
    path: "log.db",
    holds: "tool calls of sessions with their commands, copied into the log, with the calls a guard answered and the scripts of a call that no guard could read, those a person let through and why, and the files or words a guide was given or named for",
    typed_by_a_person: true,
    count,
    remove,
};

pub const COPIED_EVENTS: &[&str] = &[
    "session.tool",
    "review.tool",
    "owner_session.tool",
    "guard.allowed",
    "guard.fired",
    "guard.script_not_read",
    "guide.delivered",
    "guide.held_back",
    "shell.refused",
];

struct Group {
    held: Held,
    events: Vec<i64>,
}

fn rows_wanted() -> String {
    let names = COPIED_EVENTS
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "SELECT id, at, length(CAST(fields AS BLOB)),
           COALESCE(json_extract(fields, '$.unit'), json_extract(fields, '$.task')),
           json_extract(fields, '$.attempt'), json_extract(fields, '$.job'),
           json_extract(fields, '$.session'), json_extract(fields, '$.thread'),
           json_extract(fields, '$.holder')
         FROM event WHERE name IN ({names})
           AND (name != 'guard.fired'
             OR json_extract(fields, '$.call') IS NOT NULL
             OR json_extract(fields, '$.instead') IS NOT NULL)
           AND (name != 'guard.script_not_read'
             OR json_extract(fields, '$.script') IS NOT NULL)
         ORDER BY id"
    )
}

fn groups(state_dir: &Path) -> anyhow::Result<Vec<Group>> {
    let Some(opened) = open(state_dir)? else {
        return Ok(Vec::new());
    };
    let whose = Whose::read(&opened)?;
    let mut groups: BTreeMap<(Vec<String>, Option<i64>), Group> = BTreeMap::new();
    for row in opened.reader.query(&rows_wanted())?.rows {
        let [id, at, bytes, unit, attempt, job, session, thread, holder] = row.as_slice() else {
            continue;
        };
        let Some(id) = id.as_i64() else { continue };
        let at = from_micros(at.as_i64().unwrap_or_default())?;
        let attempt = unit.as_i64().zip(attempt.as_i64());
        let unit = unit.as_i64();
        let mut sessions = sessions_of(&whose, attempt, job, [session, thread, holder]);
        sessions.sort_unstable();
        let group = groups
            .entry((sessions.clone(), unit))
            .or_insert_with(|| Group {
                held: Held {
                    sessions,
                    unit,
                    first: Some(at),
                    last: None,
                    bytes: 0,
                    shared_bytes: BTreeMap::new(),
                    whole_file: None,
                },
                events: Vec::new(),
            });
        group.held.first = group.held.first.min(Some(at));
        group.held.last = later(group.held.last, at);
        group.held.bytes += bytes.as_u64().unwrap_or_default();
        group.events.push(id);
    }
    Ok(groups.into_values().collect())
}

fn later(last: Option<Timestamp>, at: Timestamp) -> Option<Timestamp> {
    last.max(Some(at))
}

fn sessions_of(
    whose: &Whose,
    attempt: Option<Attempt>,
    job: &Value,
    [session, thread, holder]: [&Value; 3],
) -> Vec<String> {
    if let Some(session) = text(session) {
        vec![session]
    } else if let Some(thread) = text(thread) {
        whose.of_thread(&thread)
    } else if let Some(holder) = text(holder) {
        whose.of_holder(&holder)
    } else if let Some(job) = job.as_i64() {
        whose.of_job(job)
    } else {
        attempt.map_or_else(Vec::new, |attempt| whose.of_attempt(attempt))
    }
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let groups = groups(state_dir)?;
    Ok(groups.into_iter().map(|group| group.held).collect())
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    let log = wf::log_path(state_dir);
    if !log.try_exists()? {
        return Ok(());
    }
    let events: Vec<i64> = groups(state_dir)?
        .into_iter()
        .filter(|group| goes(&group.held))
        .flat_map(|group| group.events)
        .collect();
    Ok(logdb::remove(&log, &events)?)
}
