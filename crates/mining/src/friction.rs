use std::collections::{BTreeSet, HashMap};

use serde::Serialize;
use sha2::{Digest, Sha256};
use wf::report::one_line;

use crate::calls::{Call, Calls, Session};
use crate::detectors::DETECTORS;

pub const MAX_EXAMPLES: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Command,
    InlineScript,
    Read,
    Request,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Command => "command",
            Kind::InlineScript => "inline-script",
            Kind::Read => "read",
            Kind::Request => "request",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Example {
    pub unit_title: Option<String>,
    pub unit: Option<i64>,
    pub attempt: Option<i64>,
    pub job: Option<i64>,
    pub n: i64,
    pub tool: String,
    pub input: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Friction {
    pub title: String,
    pub name: String,
    pub kind: Kind,
    pub sessions: usize,
    pub units: usize,
    pub calls: usize,
    pub sessions_examined: usize,
    pub examples: Vec<Example>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FrictionList {
    pub sessions_examined: usize,
    pub friction: Vec<Friction>,
}

pub fn friction(calls: &Calls) -> FrictionList {
    let mut friction: Vec<Friction> = DETECTORS.iter().flat_map(|detect| detect(calls)).collect();
    friction.sort_by(|a, b| {
        (b.sessions, b.units, b.calls)
            .cmp(&(a.sessions, a.units, a.calls))
            .then_with(|| (&a.title, a.kind).cmp(&(&b.title, b.kind)))
    });
    FrictionList {
        sessions_examined: calls.sessions(),
        friction,
    }
}

fn name_of(kind: Kind, shape: &str) -> String {
    let hash: String = Sha256::digest(shape.as_bytes())
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}:{hash}", kind.as_str())
}

fn one_per_session_first<'a>(behind: &[&'a Call]) -> Vec<&'a Call> {
    let mut seen: HashMap<Session, usize> = HashMap::new();
    let mut in_turns: Vec<(usize, &Call)> = behind
        .iter()
        .map(|call| {
            let turn = seen.entry(call.session).or_default();
            *turn += 1;
            (*turn, *call)
        })
        .collect();
    in_turns.sort_by_key(|(turn, _)| *turn);
    in_turns
        .into_iter()
        .take(MAX_EXAMPLES)
        .map(|(_, call)| call)
        .collect()
}

impl Friction {
    pub fn new(
        kind: Kind,
        shape: String,
        behind: &[&Call],
        sessions_examined: usize,
        unit_titles: &HashMap<i64, String>,
    ) -> Friction {
        let sessions: BTreeSet<Session> = behind.iter().map(|call| call.session).collect();
        let units: BTreeSet<i64> = sessions
            .iter()
            .filter_map(|session| session.key.unit())
            .collect();
        Friction {
            name: name_of(kind, &shape),
            title: shape,
            kind,
            sessions: sessions.len(),
            units: units.len(),
            calls: behind.len(),
            sessions_examined,
            examples: one_per_session_first(behind)
                .into_iter()
                .map(|call| Example {
                    unit_title: call
                        .session
                        .key
                        .unit()
                        .and_then(|unit| unit_titles.get(&unit).cloned()),
                    unit: call.session.key.unit(),
                    attempt: call.session.key.attempt(),
                    job: call.session.key.job(),
                    n: call.logged.n,
                    tool: call.logged.tool.clone(),
                    input: call.logged.input.clone(),
                })
                .collect(),
        }
    }

    pub fn human(&self) -> String {
        let mut lines = vec![
            format!("{} ({})", self.title, self.name),
            format!(
                "sessions: {} of {} examined, units: {}, calls: {}",
                self.sessions, self.sessions_examined, self.units, self.calls
            ),
            String::from("examples:"),
        ];
        lines.extend(self.examples.iter().map(Example::human));
        lines.join("\n")
    }
}

impl Example {
    fn human(&self) -> String {
        let mut session = match self.unit {
            Some(unit) => format!(
                "{} (unit {unit})",
                self.unit_title.as_deref().unwrap_or("no unit in the store")
            ),
            None => String::from("a session in no unit"),
        };
        if let Some(attempt) = self.attempt {
            session.push_str(&format!(", attempt {attempt}"));
        }
        if let Some(job) = self.job {
            session.push_str(&format!(", job {job}"));
        }
        format!(
            "  {session}, call {}\n    {}: {}",
            self.n,
            self.tool,
            one_line(&self.input)
        )
    }
}

impl FrictionList {
    pub fn named(&self, name: &str) -> Option<&Friction> {
        self.friction.iter().find(|friction| friction.name == name)
    }

    pub fn human(&self) -> String {
        let examined = format!("sessions examined: {}", self.sessions_examined);
        if self.friction.is_empty() {
            return format!("{examined}\nnothing recurs");
        }
        let mut rows = vec![["SESSIONS", "UNITS", "CALLS", "TITLE", "NAME"].map(String::from)];
        rows.extend(self.friction.iter().map(|friction| {
            [
                friction.sessions.to_string(),
                friction.units.to_string(),
                friction.calls.to_string(),
                one_line(&friction.title),
                friction.name.clone(),
            ]
        }));
        format!("{examined}\n{}", wf::table(&rows))
    }
}
