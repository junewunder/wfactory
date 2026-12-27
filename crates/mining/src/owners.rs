use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context;
use serde::Serialize;
use serde_json::Value;

use crate::calls::StateLog;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct OwnerSession(String);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OwnerSessions {
    pub sessions_started: usize,
    pub harness_tool_calls: usize,
    pub calls_copied_to_units: usize,
    pub tools: Vec<OwnerToolUse>,
    pub jobs: Vec<OwnerJobUse>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnerToolUse {
    pub tool: String,
    pub sessions: usize,
    pub calls: usize,
    pub refused: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnerJobUse {
    pub job: String,
    pub sessions: usize,
    pub starts: usize,
}

const ASKED_BY_OWNER_SESSIONS: &str = "
SELECT json_extract(fields, '$.owner_session'), at, name,
  COALESCE(json_extract(fields, '$.tool'), json_extract(fields, '$.run')),
  json_extract(fields, '$.refused')
FROM event
WHERE name IN ('mcp.owner_session_started', 'tool.called', 'job.started_by_owner_session')
  AND json_extract(fields, '$.owner_session') IS NOT NULL";

const COPIED_FROM_OWNER_SESSIONS: &str = "
WITH RECURSIVE around(event, at, span) AS (
  SELECT id, at, span FROM event
  WHERE name = 'session.tool' AND COALESCE(json_extract(fields, '$.thread'), json_extract(fields, '$.session')) IS NOT NULL
    AND json_extract(fields, '$.subagent') IS NULL
  UNION ALL
  SELECT around.event, around.at, span.parent FROM around JOIN span ON span.id = around.span
)
SELECT json_extract(span.fields, '$.owner_session'), around.at
FROM around JOIN span ON span.id = around.span
WHERE span.name = 'owner_session'";

enum Asked {
    Started,
    Called { tool: String, refused: bool },
    StartedJob(Option<String>),
    Copied,
}

#[derive(Default)]
struct Logged {
    last_at_micros: i64,
    asked: Vec<Asked>,
}

#[derive(Default)]
struct Use<'a> {
    sessions: BTreeSet<&'a OwnerSession>,
    times: usize,
    refused: usize,
}

impl<'a> Use<'a> {
    fn count(&mut self, session: &'a OwnerSession, refused: bool) {
        self.sessions.insert(session);
        self.times += 1;
        self.refused += usize::from(refused);
    }
}

fn asked(name: &Value, what: &Value, refused: &Value) -> anyhow::Result<Asked> {
    let named = what.as_str().map(String::from);
    Ok(match name.as_str() {
        Some("tool.called") => Asked::Called {
            tool: named.context("a tool.called event names no tool")?,
            refused: refused.as_i64() == Some(1),
        },
        Some("job.started_by_owner_session") => Asked::StartedJob(named),
        _ => Asked::Started,
    })
}

fn job_that_ran<'a>(run: &str, owner_jobs: &'a [String]) -> Option<&'a str> {
    let ran = |job: &&str| {
        run.strip_prefix(*job)
            .is_some_and(|target| target.is_empty() || target.starts_with(' '))
    };
    owner_jobs
        .iter()
        .map(String::as_str)
        .filter(ran)
        .max_by_key(|job| job.len())
}

impl StateLog {
    pub fn owner_sessions(
        &self,
        since_micros: Option<i64>,
        owner_jobs: &[String],
    ) -> anyhow::Result<OwnerSessions> {
        let mut sessions: BTreeMap<OwnerSession, Logged> = BTreeMap::new();
        let mut keep = |session: &Value, at: &Value, asked: Asked| -> anyhow::Result<()> {
            let session = session
                .as_str()
                .context("the id of a session someone opened is not text")?;
            let at = at.as_i64().context("the time of an event is no integer")?;
            let logged = sessions
                .entry(OwnerSession(session.to_owned()))
                .or_default();
            logged.last_at_micros = logged.last_at_micros.max(at);
            logged.asked.push(asked);
            Ok(())
        };
        for row in self.reader.query(ASKED_BY_OWNER_SESSIONS)?.rows {
            if let [session, at, name, what, refused] = row.as_slice() {
                keep(session, at, asked(name, what, refused)?)?;
            }
        }
        for row in self.reader.query(COPIED_FROM_OWNER_SESSIONS)?.rows {
            if let [session, at] = row.as_slice() {
                keep(session, at, Asked::Copied)?;
            }
        }
        sessions
            .retain(|_, logged| since_micros.is_none_or(|since| logged.last_at_micros >= since));
        Ok(OwnerSessions::of(&sessions, owner_jobs))
    }
}

impl OwnerSessions {
    fn of(sessions: &BTreeMap<OwnerSession, Logged>, owner_jobs: &[String]) -> OwnerSessions {
        let mut tools: BTreeMap<&str, Use<'_>> = BTreeMap::new();
        let mut jobs: BTreeMap<&str, Use<'_>> = BTreeMap::new();
        let mut calls_copied_to_units = 0;
        for (session, logged) in sessions {
            for asked in &logged.asked {
                match asked {
                    Asked::Started => {}
                    Asked::Called { tool, refused } => {
                        tools.entry(tool).or_default().count(session, *refused);
                    }
                    Asked::StartedJob(run) => {
                        let not_forgotten = run.as_deref();
                        if let Some(job) =
                            not_forgotten.and_then(|run| job_that_ran(run, owner_jobs))
                        {
                            jobs.entry(job).or_default().count(session, false);
                        }
                    }
                    Asked::Copied => calls_copied_to_units += 1,
                }
            }
        }
        let mut tools: Vec<OwnerToolUse> = tools
            .into_iter()
            .map(|(tool, used)| OwnerToolUse {
                tool: tool.to_owned(),
                sessions: used.sessions.len(),
                calls: used.times,
                refused: used.refused,
            })
            .collect();
        tools.sort_by_key(|tool| std::cmp::Reverse((tool.sessions, tool.calls)));
        OwnerSessions {
            sessions_started: sessions.len(),
            harness_tool_calls: tools.iter().map(|tool| tool.calls).sum(),
            calls_copied_to_units,
            tools,
            jobs: owner_jobs
                .iter()
                .map(|job| {
                    let used = jobs.get(job.as_str());
                    OwnerJobUse {
                        job: job.clone(),
                        sessions: used.map_or(0, |used| used.sessions.len()),
                        starts: used.map_or(0, |used| used.times),
                    }
                })
                .collect(),
        }
    }

    pub fn human(&self) -> Option<String> {
        if self.sessions_started == 0 {
            return None;
        }
        let mut lines = vec![
            format!("sessions someone opened: {}", self.sessions_started),
            format!("  harness tool calls: {}", self.harness_tool_calls),
        ];
        if self.calls_copied_to_units > 0 {
            lines.push(format!(
                "  calls copied to the units they took, counted there and not here: {}",
                self.calls_copied_to_units
            ));
        }
        if !self.tools.is_empty() {
            let mut rows = vec![["SESSIONS", "CALLS", "REFUSED", "HARNESS TOOL"].map(String::from)];
            rows.extend(self.tools.iter().map(|tool| {
                [
                    self.out_of_started(tool.sessions),
                    tool.calls.to_string(),
                    tool.refused.to_string(),
                    tool.tool.clone(),
                ]
            }));
            lines.push(wf::table(&rows));
        }
        if !self.jobs.is_empty() {
            let mut rows = vec![["SESSIONS", "STARTS", "JOB"].map(String::from)];
            rows.extend(self.jobs.iter().map(|job| {
                [
                    self.out_of_started(job.sessions),
                    job.starts.to_string(),
                    job.job.clone(),
                ]
            }));
            lines.push(wf::table(&rows));
        }
        Some(lines.join("\n"))
    }

    fn out_of_started(&self, sessions: usize) -> String {
        format!("{sessions} of {}", self.sessions_started)
    }
}
