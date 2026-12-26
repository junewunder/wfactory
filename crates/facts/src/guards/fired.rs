use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use logdb::{EventRow, Filter, Reader};
use serde::Serialize;
use serde_json::Value;

use crate::logged::from_micros;
use crate::sessions::SUBAGENTS_FILE_PREFIX;

const FIRED: &str = "guard.fired";
const GAINED_BY_A_PACK: &str = "guard.new_in_pack";
const LAST_HEARD: &str = "
SELECT json_extract(fields, '$.session'), max(opened_at) FROM span
WHERE name = 'hook' AND json_extract(fields, '$.session') IS NOT NULL
GROUP BY json_extract(fields, '$.session')";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answered {
    Refused,
    Asked,
    Warned,
    OnlyWatched,
}

pub(super) struct Fired {
    pub guard: String,
    pub answered: Answered,
    pub session: Option<String>,
    pub subagent: Option<String>,
    pub at: Timestamp,
    pub call: Option<String>,
    pub instead: Option<String>,
    pub through_a_script: bool,
}

#[derive(Default)]
pub(super) struct Heard {
    pub fired: Vec<Fired>,
    pub sessions: BTreeMap<String, Timestamp>,
    pub in_a_pack_since: BTreeMap<String, Timestamp>,
}

impl Answered {
    fn as_logged(row: &EventRow) -> Option<Answered> {
        if row.fields["watching"] == true {
            return Some(Answered::OnlyWatched);
        }
        match row.fields["answer"].as_str()? {
            "refuse" | "refuse_once" => Some(Answered::Refused),
            "ask" => Some(Answered::Asked),
            "warn" | "told_after" => Some(Answered::Warned),
            _ => None,
        }
    }

    pub fn in_words(self) -> &'static str {
        match self {
            Answered::Refused => "refused",
            Answered::Asked => "asked a person",
            Answered::Warned => "warned",
            Answered::OnlyWatched => "only watched",
        }
    }
}

impl Fired {
    fn as_logged(row: &EventRow) -> anyhow::Result<Option<Fired>> {
        let text = |name: &str| row.fields[name].as_str().map(str::to_owned);
        let (Some(guard), Some(answered)) = (text("guard"), Answered::as_logged(row)) else {
            return Ok(None);
        };
        Ok(Some(Fired {
            guard,
            answered,
            session: text("session").filter(|session| !session.is_empty()),
            subagent: text("subagent"),
            at: from_micros(row.at_micros)?,
            call: text("call"),
            instead: text("instead"),
            through_a_script: text("script").is_some(),
        }))
    }

    pub fn is_of_the_thread(&self, subagent: Option<&str>) -> bool {
        let id = |name: &'_ str| {
            name.strip_prefix(SUBAGENTS_FILE_PREFIX)
                .unwrap_or(name)
                .to_owned()
        };
        self.subagent.as_deref().map(id) == subagent.map(id)
    }
}

impl Heard {
    pub fn since<'a>(
        state_dir: &Path,
        since: Timestamp,
        that_wf_started: impl Iterator<Item = (&'a str, Timestamp)>,
    ) -> anyhow::Result<Heard> {
        let log = wf::log_path(state_dir);
        if !log.try_exists()? {
            return Ok(Heard::default());
        }
        let reader = Reader::open(&log, None)
            .with_context(|| format!("cannot read the log at {}", log.display()))?;
        let named = |name: &str| {
            reader.events(&Filter {
                name: Some(name.to_owned()),
                limit: u32::MAX,
                ..Filter::default()
            })
        };
        let mut heard = Heard::default();
        let mut first_fired: BTreeMap<String, Timestamp> = BTreeMap::new();
        for row in named(FIRED)? {
            if let Some(fired) = Fired::as_logged(&row)? {
                first_fired
                    .entry(fired.guard.clone())
                    .and_modify(|first| *first = fired.at.min(*first))
                    .or_insert(fired.at);
                if fired.at >= since {
                    heard.fired.push(fired);
                }
            }
        }
        heard.fired.sort_by_key(|fired| fired.at);
        for row in named(GAINED_BY_A_PACK)? {
            if let Some(guard) = row.fields["guard"].as_str() {
                let at = from_micros(row.at_micros)?;
                let at = first_fired.get(guard).map_or(at, |first| at.min(*first));
                heard
                    .in_a_pack_since
                    .entry(guard.to_owned())
                    .and_modify(|first| *first = at.min(*first))
                    .or_insert(at);
            }
        }
        let mut last_heard: Vec<(String, Timestamp)> = that_wf_started
            .map(|(session, last)| (session.to_owned(), last))
            .collect();
        for row in reader.query(LAST_HEARD)?.rows {
            if let [Value::String(session), last] = row.as_slice()
                && let Some(last) = last.as_i64()
            {
                last_heard.push((session.clone(), from_micros(last)?));
            }
        }
        let fired = heard.fired.iter();
        last_heard.extend(fired.filter_map(|fired| Some((fired.session.clone()?, fired.at))));
        for (session, at) in last_heard {
            if at >= since && !session.is_empty() {
                let last = heard.sessions.entry(session).or_insert(at);
                *last = at.max(*last);
            }
        }
        Ok(heard)
    }
}
