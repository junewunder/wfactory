use std::collections::{BTreeMap, BTreeSet, HashMap};

use lane::{MemberTag, OwnerJobTag};
use serde_json::Value;

use super::Opened;
use super::whose::{Whose, text};

const SPANS: &str = "
SELECT id, parent, COALESCE(json_extract(fields, '$.unit'), json_extract(fields, '$.task')),
  CASE name WHEN 'step' THEN json_extract(fields, '$.kind') END,
  json_extract(fields, '$.session'), json_extract(fields, '$.thread'),
  json_extract(fields, '$.pull_requests'), json_extract(fields, '$.owner_session')
FROM span ORDER BY id";

const LAUNCHED_AND_ENDED: &str = "
SELECT name, span, json_extract(fields, '$.id'), json_extract(fields, '$.name'),
  json_extract(fields, '$.tag'), json_extract(fields, '$.actor')
FROM event WHERE name IN ('job.launched', 'job.ended') ORDER BY id";

const SERVERS: &str = "
SELECT DISTINCT json_extract(fields, '$.owner_session'), json_extract(fields, '$.holder')
FROM event WHERE name IN ('mcp.owner_session_started', 'mcp.owner_session_named', 'owner_session.calls_not_copied',
  'owner_session.ended', 'owner_session.tool')";

const PULL_REQUESTS: &str =
    "SELECT pull_request, unit FROM state.fence WHERE pull_request IS NOT NULL";

const NAMES_ITS_JOB: &str = " --unit ";

pub(super) type OfWhom = (Option<i64>, Vec<String>);

#[derive(Clone, Default)]
pub(super) struct Around {
    pub unit: Option<i64>,
    pub step: Option<String>,
    session: Option<String>,
    thread: Option<String>,
    server: Option<String>,
    pull_requests: Vec<i64>,
}

impl Around {
    fn sessions(&self, whose: &Whose) -> Vec<String> {
        match (&self.session, &self.thread) {
            (Some(session), _) => vec![session.clone()],
            (None, Some(thread)) => whose.of_thread(thread),
            (None, None) => Vec::new(),
        }
    }
}

struct Launched {
    of: Vec<OfWhom>,
    ended: bool,
}

pub(super) struct Launches<'w> {
    whose: &'w Whose,
    spans: HashMap<i64, Around>,
    servers: HashMap<String, BTreeSet<String>>,
    units_of: HashMap<i64, i64>,
    jobs: BTreeMap<i64, Launched>,
    named: HashMap<String, i64>,
}

fn spans(opened: &Opened) -> anyhow::Result<HashMap<i64, Around>> {
    let mut spans: HashMap<i64, Around> = HashMap::new();
    for row in opened.reader.query(SPANS)?.rows {
        let [
            id,
            parent,
            unit,
            step,
            session,
            thread,
            pull_requests,
            server,
        ] = row.as_slice()
        else {
            continue;
        };
        let outside = parent
            .as_i64()
            .and_then(|parent| spans.get(&parent).cloned())
            .unwrap_or_default();
        if let Some(id) = id.as_i64() {
            let around = Around {
                unit: unit.as_i64().or(outside.unit),
                step: text(step).or(outside.step),
                session: text(session).or(outside.session),
                thread: text(thread).or(outside.thread),
                server: text(server).or(outside.server),
                pull_requests: pull_requests
                    .as_str()
                    .and_then(|numbers| serde_json::from_str(numbers).ok())
                    .unwrap_or(outside.pull_requests),
            };
            spans.insert(id, around);
        }
    }
    Ok(spans)
}

impl<'w> Launches<'w> {
    pub fn read(opened: &Opened, whose: &'w Whose) -> anyhow::Result<Launches<'w>> {
        let mut launches = Launches {
            whose,
            spans: spans(opened)?,
            servers: HashMap::new(),
            units_of: HashMap::new(),
            jobs: BTreeMap::new(),
            named: HashMap::new(),
        };
        for row in opened.reader.query(SERVERS)?.rows {
            if let [Value::String(server), Value::String(holder)] = row.as_slice() {
                let of_it = launches.servers.entry(server.clone()).or_default();
                of_it.extend(whose.of_holder(holder));
            }
        }
        if opened.has_store {
            for row in opened.reader.query(PULL_REQUESTS)?.rows {
                if let [pull_request, unit] = row.as_slice()
                    && let Some((pull_request, unit)) = pull_request.as_i64().zip(unit.as_i64())
                {
                    launches.units_of.insert(pull_request, unit);
                }
            }
        }
        for row in opened.reader.query(LAUNCHED_AND_ENDED)?.rows {
            let [event, span, job, name, tag, actor] = row.as_slice() else {
                continue;
            };
            let Some(job) = job.as_i64() else { continue };
            if event == "job.ended" {
                if let Some(launched) = launches.jobs.get_mut(&job) {
                    launched.ended = true;
                }
                continue;
            }
            let of = if actor == lane::KEEPER_ACTOR {
                Vec::new()
            } else {
                launches.of_whom(tag.as_str(), launches.around(span))
            };
            launches.jobs.insert(job, Launched { of, ended: false });
            launches.named.extend(text(name).map(|name| (name, job)));
        }
        Ok(launches)
    }

    pub fn around(&self, span: &Value) -> Option<&Around> {
        self.spans.get(&span.as_i64()?)
    }

    pub fn of_whom(&self, tag: Option<&str>, around: Option<&Around>) -> Vec<OfWhom> {
        if tag.and_then(MemberTag::parse).is_some() {
            return Vec::new();
        }
        if let Some(asked) = tag.and_then(OwnerJobTag::parse) {
            let sessions = match &asked.holder {
                Some(holder) => self.whose.of_holder(holder),
                None => self.of_server(&asked.server),
            };
            return vec![(None, sessions)];
        }
        let unit = tag
            .and_then(lane::attempt_of_job)
            .map(|(unit, _)| unit.0)
            .or_else(|| around?.unit);
        let sessions = around.map_or_else(Vec::new, |around| around.sessions(self.whose));
        if !sessions.is_empty() {
            return vec![(unit, sessions)];
        }
        if let Some(unit) = unit {
            return self.of_unit(unit).into_iter().collect();
        }
        if let Some(server) = around.and_then(|around| around.server.as_ref()) {
            return vec![(None, self.of_server(server))];
        }
        let gated: Vec<OfWhom> = around
            .into_iter()
            .flat_map(|around| &around.pull_requests)
            .filter_map(|pull_request| self.of_unit(*self.units_of.get(pull_request)?))
            .collect();
        if gated.is_empty() {
            vec![(None, Vec::new())]
        } else {
            gated
        }
    }

    fn of_server(&self, server: &str) -> Vec<String> {
        let known = self.servers.get(server).into_iter().flatten();
        known.cloned().collect()
    }

    pub fn of_a_session_around(&self, around: &Around) -> Option<Vec<String>> {
        let server = around.server.as_ref();
        Some(around.sessions(self.whose))
            .filter(|sessions| !sessions.is_empty())
            .or_else(|| server.map(|server| self.of_server(server)))
    }

    fn of_unit(&self, unit: i64) -> Option<OfWhom> {
        self.whose
            .a_session_ran_for(unit)
            .then(|| (Some(unit), self.whose.of_unit(unit)))
    }

    pub fn of_job(&self, job: i64) -> Option<&[OfWhom]> {
        self.jobs.get(&job).map(|launched| launched.of.as_slice())
    }

    pub fn job_started_by(&self, command: &str) -> Option<i64> {
        let (_, named) = command.split_once(NAMES_ITS_JOB)?;
        self.named.get(named.split_whitespace().next()?).copied()
    }

    pub fn ended(&self) -> impl Iterator<Item = (i64, &[OfWhom])> {
        self.jobs
            .iter()
            .filter(|(job, launched)| launched.ended && !self.whose.jobs.contains_key(job))
            .map(|(job, launched)| (*job, launched.of.as_slice()))
    }
}
