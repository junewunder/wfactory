use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::Timestamp;
use serde::Serialize;
use wf::report::{SessionKey, Step};

use crate::calls::{SessionCalls, StateLog, sessions_of};
use crate::detectors::requested;
use crate::judged::{Coverage, Reason};
use crate::offers::{Offered, once_each};

const TOOLS_OFFERED: &str = "tools.offered";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OfferKind {
    Check,
    Job,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfferUse {
    pub step: Step,
    pub kind: OfferKind,
    pub name: String,
    pub sessions_offered: usize,
    pub sessions_called: usize,
    pub calls: usize,
    pub last_call: Option<Timestamp>,
    pub first_session: Timestamp,
    pub last_session: Timestamp,
    pub units: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfferedReport {
    #[serde(flatten)]
    pub coverage: Coverage,
    pub min_sessions: usize,
    pub offered: Vec<OfferUse>,
    pub never_called: Vec<OfferUse>,
}

pub(crate) type Uses = BTreeMap<(OfferKind, String), CallCount>;

#[derive(Default)]
pub(crate) struct ToolOffers {
    first_at_micros: Option<i64>,
    by_effect: HashMap<(SessionKey, Step, i64), BTreeSet<String>>,
}

impl StateLog {
    pub(crate) fn tool_offers(&self) -> anyhow::Result<ToolOffers> {
        let mut offers = ToolOffers::default();
        for row in self.reader.events(&logdb::Filter {
            name: Some(TOOLS_OFFERED.to_owned()),
            limit: u32::MAX,
            ..logdb::Filter::default()
        })? {
            let first = offers.first_at_micros.get_or_insert(row.at_micros);
            *first = (*first).min(row.at_micros);
            let fields = row.fields;
            let step = match fields["kind"].as_str() {
                Some("session") => Step::Session,
                Some("review") => Step::Review,
                _ => continue,
            };
            let (Some(key), Some(effect), Some(tools)) = (
                wf::report::session_of(&fields),
                fields["effect"].as_i64(),
                fields["tools"].as_str(),
            ) else {
                continue;
            };
            if let Ok(names) = serde_json::from_str::<Vec<String>>(tools) {
                offers
                    .by_effect
                    .entry((key, step, effect))
                    .or_default()
                    .extend(names);
            }
        }
        Ok(offers)
    }

    pub fn offered(
        &self,
        since_micros: Option<i64>,
        min_sessions: usize,
    ) -> anyhow::Result<OfferedReport> {
        let sessions = sessions_of(&self.sources()?, since_micros);
        let offers = self.known_offers(&sessions)?;
        let tools = self.tool_offers()?;
        let mut totals = BTreeMap::new();
        let mut skipped = Vec::new();
        let mut examined = 0;
        for logged in once_each(&sessions) {
            let step = logged.session.step;
            let key = logged.session.key;
            examined += 1;
            let counts = match tools.uses(logged, offers.get(&logged.session)) {
                Ok(counts) => counts,
                Err(reason) => {
                    skipped.push(reason);
                    continue;
                }
            };
            let at = Timestamp::from_microsecond(logged.last_at_micros)?;
            for ((kind, name), calls) in counts {
                let total = totals
                    .entry((step, kind, name))
                    .or_insert_with(|| Total::new(at));
                total.include(at, key.unit(), calls);
            }
        }
        let offered: Vec<_> = totals
            .into_iter()
            .map(|((step, kind, name), total)| total.report(step, kind, name))
            .collect::<anyhow::Result<_>>()?;
        let never_called = offered
            .iter()
            .filter(|row| row.sessions_called == 0 && row.sessions_offered >= min_sessions)
            .cloned()
            .collect();
        Ok(OfferedReport {
            coverage: Coverage::new(examined, skipped.len(), skipped.iter()),
            min_sessions,
            offered,
            never_called,
        })
    }
}

impl ToolOffers {
    pub(crate) fn uses(
        &self,
        logged: &SessionCalls,
        offered: Option<&Offered>,
    ) -> Result<Uses, Reason> {
        let offered = offered.ok_or(Reason::OfferUnknown)?;
        uses(logged, offered, self.for_session(logged)?)
    }

    fn for_session(&self, logged: &SessionCalls) -> Result<&BTreeSet<String>, Reason> {
        let key = logged.session.key.without_job();
        let step = logged.session.step;
        if let Some(effect) = logged.effect
            && let Some(names) = self.by_effect.get(&(key, step, effect))
        {
            return Ok(names);
        }
        if self
            .first_at_micros
            .is_none_or(|first| logged.last_at_micros < first)
        {
            return Err(Reason::EventNotYetWritten {
                event: TOOLS_OFFERED.to_owned(),
            });
        }
        Err(Reason::ToolsUnknown)
    }
}

#[derive(Default)]
pub(crate) struct CallCount {
    pub count: usize,
    last_at_micros: Option<i64>,
}

impl CallCount {
    fn add(&mut self, count: usize, last_at_micros: Option<i64>) {
        self.count += count;
        self.last_at_micros = self.last_at_micros.max(last_at_micros);
    }
}

fn uses(
    logged: &SessionCalls,
    offered: &Offered,
    tools: &BTreeSet<String>,
) -> Result<Uses, Reason> {
    if logged.calls_missing() {
        return Err(Reason::CallsMissing);
    }
    let mut counts = BTreeMap::new();
    for (kind, commands) in [
        (OfferKind::Check, &offered.checks),
        (OfferKind::Job, &offered.jobs),
    ] {
        for command in commands {
            counts.insert((kind, command.name.clone()), CallCount::default());
        }
    }
    for name in tools {
        counts.insert((OfferKind::Tool, name.clone()), CallCount::default());
    }
    let prefix = lane::served_name("");
    for call in &logged.calls {
        let Some(tool) = call.logged.tool.strip_prefix(&prefix) else {
            continue;
        };
        let kind = match tool {
            lane::RUN_CHECK_TOOL => Some(OfferKind::Check),
            lane::START_JOB_TOOL => Some(OfferKind::Job),
            _ => None,
        };
        if let Some(kind) = kind {
            let Some(asked) = requested(call) else {
                if call.logged.input_reached_limit() {
                    return Err(Reason::InputCut);
                }
                continue;
            };
            let Some(command) = counts.get_mut(&(kind, asked.name)) else {
                continue;
            };
            command.add(1, call.logged.at_micros);
        }
        if let Some(count) = counts.get_mut(&(OfferKind::Tool, tool.to_owned())) {
            count.add(1, call.logged.at_micros);
        }
    }
    Ok(counts)
}

struct Total {
    sessions_offered: usize,
    sessions_called: usize,
    calls: CallCount,
    first: Timestamp,
    last: Timestamp,
    units: BTreeSet<i64>,
}

impl Total {
    fn new(at: Timestamp) -> Self {
        Self {
            sessions_offered: 0,
            sessions_called: 0,
            calls: CallCount::default(),
            first: at,
            last: at,
            units: BTreeSet::new(),
        }
    }

    fn include(&mut self, at: Timestamp, unit: Option<i64>, calls: CallCount) {
        self.sessions_offered += 1;
        self.sessions_called += usize::from(calls.count > 0);
        self.calls.add(calls.count, calls.last_at_micros);
        self.first = self.first.min(at);
        self.last = self.last.max(at);
        self.units.extend(unit);
    }

    fn report(self, step: Step, kind: OfferKind, name: String) -> anyhow::Result<OfferUse> {
        Ok(OfferUse {
            step,
            kind,
            name,
            sessions_offered: self.sessions_offered,
            sessions_called: self.sessions_called,
            calls: self.calls.count,
            last_call: self
                .calls
                .last_at_micros
                .map(Timestamp::from_microsecond)
                .transpose()?,
            first_session: self.first,
            last_session: self.last,
            units: self.units.len(),
        })
    }
}

impl OfferKind {
    pub(crate) const ALL: [OfferKind; 3] = [OfferKind::Check, OfferKind::Job, OfferKind::Tool];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            OfferKind::Check => "check",
            OfferKind::Job => "job",
            OfferKind::Tool => "tool",
        }
    }
}

impl OfferUse {
    fn step(&self) -> &'static str {
        match self.step {
            Step::Session => "session",
            Step::Review => "review",
        }
    }
}

impl OfferedReport {
    pub fn human(&self) -> String {
        if self.coverage.sessions_examined == 0 {
            return String::from("no sessions in this period");
        }
        let mut lines = vec![self.coverage.human()];
        if !self.offered.is_empty() {
            let mut rows = vec![
                [
                    "STEP",
                    "KIND",
                    "NAME",
                    "SESSIONS CALLED",
                    "CALLS",
                    "LAST CALL",
                ]
                .map(String::from),
            ];
            rows.extend(self.offered.iter().map(|row| {
                let last = match row.last_call {
                    Some(at) => at.to_string(),
                    None if row.sessions_offered < self.min_sessions => {
                        String::from("too few sessions to say")
                    }
                    None => String::from("-"),
                };
                [
                    row.step().to_owned(),
                    row.kind.as_str().to_owned(),
                    row.name.clone(),
                    format!("{} of {}", row.sessions_called, row.sessions_offered),
                    row.calls.to_string(),
                    last,
                ]
            }));
            lines.push(wf::table(&rows));
        }
        lines.push(format!(
            "\nNever called (offered to at least {})",
            counted(self.min_sessions, "session")
        ));
        if self.never_called.is_empty() {
            lines.push(String::from("  none"));
        }
        lines.extend(self.never_called.iter().map(|row| {
            format!(
                "  {} {} {}, 0 of {}, {}, {} to {}",
                row.step(),
                row.kind.as_str(),
                row.name,
                counted(row.sessions_offered, "session"),
                counted(row.units, "unit"),
                row.first_session,
                row.last_session
            )
        }));
        lines.join("\n")
    }
}

pub(crate) fn counted(n: usize, noun: &str) -> String {
    let plural = if n == 1 { "" } else { "s" };
    format!("{n} {noun}{plural}")
}
