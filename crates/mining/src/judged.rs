use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;
use wf::report::Step;

use crate::calls::{Call, Calls, Session, SessionCalls};
use crate::detectors::{Detector, Finds};
use crate::friction::{Detour, Kind};

const MAX_NAMED: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum Reason {
    CallsMissing,
    InputCut,
    OfferUnknown,
    ResultsUnknown,
    ToolsUnknown,
    EventNotYetWritten { event: String },
}

impl Reason {
    pub(crate) fn human(&self) -> String {
        match self {
            Reason::CallsMissing => String::from("calls missing"),
            Reason::InputCut => String::from("input cut at the limit, with no match"),
            Reason::OfferUnknown => String::from("what it was offered is unknown"),
            Reason::ResultsUnknown => String::from("the log keeps no results of calls"),
            Reason::ToolsUnknown => String::from("no readable tools.offered for this session"),
            Reason::EventNotYetWritten { event } => {
                format!("{event} not yet written when the session ran")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotJudged {
    #[serde(flatten)]
    pub reason: Reason,
    pub sessions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Coverage {
    pub sessions_examined: usize,
    pub sessions_judged: usize,
    pub not_judged: Vec<NotJudged>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnjudgedSession {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_session: Option<String>,
    pub unit_title: Option<String>,
    pub unit: Option<i64>,
    pub attempt: Option<i64>,
    pub job: Option<i64>,
    pub step: Step,
    #[serde(flatten)]
    pub reason: Reason,
    pub calls_logged: usize,
    pub calls_ran: Option<usize>,
    pub not_judged_by: Vec<Kind>,
}

pub(crate) struct Findings<'a> {
    pub kind: Kind,
    pub by_shape: BTreeMap<String, Vec<&'a Call>>,
    pub detour: Option<Detour>,
    unreadable: BTreeMap<Session, Reason>,
    cut: BTreeMap<Session, Vec<&'a Call>>,
    matched: BTreeSet<Session>,
}

fn unreadable(detector: &Detector, session: &SessionCalls, calls: &Calls) -> Option<Reason> {
    let is_logged = session.is_from_the_log();
    let unwritten = (detector.reads_events)(session.session.step)
        .into_iter()
        .filter(|_| is_logged)
        .find(|event| {
            calls
                .first_logged_micros
                .get(*event)
                .is_none_or(|first| session.last_at_micros < *first)
        });
    if let Some(event) = unwritten {
        return Some(Reason::EventNotYetWritten {
            event: event.to_owned(),
        });
    }
    if session.calls_missing() {
        return Some(Reason::CallsMissing);
    }
    if detector.reads_offer && !calls.offers.contains_key(&session.session) {
        return Some(Reason::OfferUnknown);
    }
    (detector.reads_results && is_logged).then_some(Reason::ResultsUnknown)
}

impl<'a> Findings<'a> {
    pub fn of(detector: &Detector, calls: &'a Calls) -> Findings<'a> {
        let mut found = Findings {
            kind: detector.kind,
            by_shape: BTreeMap::new(),
            detour: None,
            unreadable: BTreeMap::new(),
            cut: BTreeMap::new(),
            matched: BTreeSet::new(),
        };
        let mut taken = Vec::new();
        for session in &calls.sessions {
            if let Some(reason) = unreadable(detector, session, calls) {
                found.unreadable.insert(session.session, reason);
                continue;
            }
            let looked_at: Vec<&Call> = match detector.finds {
                Finds::InEachCall(_) | Finds::InEachCallBesideTheNext { .. } => {
                    session.calls.iter().collect()
                }
                Finds::BeforeFirstEdit { .. } => calls.before_first_edit(session),
            };
            let cut: Vec<&Call> = looked_at
                .iter()
                .copied()
                .filter(|call| (detector.reads_tool)(&call.logged.tool) && call.input_was_cut)
                .collect();
            if !cut.is_empty() {
                found.cut.insert(session.session, cut);
            }
            match detector.finds {
                Finds::InEachCall(shapes_of) => {
                    for call in looked_at {
                        let shapes: BTreeSet<String> = shapes_of(calls, call).into_iter().collect();
                        for shape in shapes {
                            found.matched.insert(session.session);
                            found.by_shape.entry(shape).or_default().push(call);
                        }
                    }
                }
                Finds::InEachCallBesideTheNext { detour, is_taken } => {
                    let behind: Vec<&Call> = looked_at
                        .iter()
                        .enumerate()
                        .filter(|(at, call)| {
                            let next = looked_at
                                .iter()
                                .skip(at + 1)
                                .find(|next| next.agent == call.agent);
                            is_taken(calls, call, next.copied())
                        })
                        .map(|(_, call)| *call)
                        .collect();
                    if !behind.is_empty() {
                        found.matched.insert(session.session);
                        found
                            .by_shape
                            .entry(detour.to_owned())
                            .or_default()
                            .extend(behind);
                    }
                }
                Finds::BeforeFirstEdit {
                    detour,
                    calls: calls_of,
                } => {
                    let behind = calls_of(calls, &looked_at);
                    if !behind.is_empty() {
                        taken.push((behind.len(), looked_at.len()));
                        found.matched.insert(session.session);
                        found
                            .by_shape
                            .entry(detour.to_owned())
                            .or_default()
                            .extend(behind);
                    }
                }
            }
        }
        found.detour = Detour::of(&taken);
        found
    }

    pub fn judges(&self, session: Session) -> bool {
        !self.unreadable.contains_key(&session)
            && (!self.cut.contains_key(&session) || self.matched.contains(&session))
    }

    pub fn not_judged(&self, matched: &BTreeSet<Session>) -> BTreeMap<Session, Reason> {
        let cut = self
            .cut
            .keys()
            .filter(|session| !matched.contains(session))
            .map(|session| (*session, Reason::InputCut));
        self.unreadable.clone().into_iter().chain(cut).collect()
    }

    pub fn has_every_call(&self) -> bool {
        self.unreadable
            .values()
            .all(|reason| matches!(reason, Reason::OfferUnknown | Reason::ResultsUnknown))
    }

    pub fn without_results(&self) -> usize {
        self.unreadable
            .values()
            .filter(|reason| **reason == Reason::ResultsUnknown)
            .count()
    }

    pub fn judges_every_call(&self, behind: &[&Call]) -> bool {
        let matched = |cut: &Call| behind.iter().any(|call| std::ptr::eq(*call, cut));
        self.unreadable.is_empty() && self.cut.values().flatten().all(|cut| matched(cut))
    }

    pub fn coverage(&self, behind: &[&Call], examined: usize) -> Coverage {
        let matched = behind.iter().map(|call| call.session).collect();
        let not_judged = self.not_judged(&matched);
        Coverage::new(examined, not_judged.len(), not_judged.values())
    }
}

impl Coverage {
    pub(crate) fn new<'a>(
        examined: usize,
        not_judged: usize,
        reasons: impl Iterator<Item = &'a Reason>,
    ) -> Coverage {
        let mut by_reason: BTreeMap<&Reason, usize> = BTreeMap::new();
        for reason in reasons {
            *by_reason.entry(reason).or_default() += 1;
        }
        Coverage {
            sessions_examined: examined,
            sessions_judged: examined - not_judged,
            not_judged: by_reason
                .into_iter()
                .map(|(reason, sessions)| NotJudged {
                    reason: reason.clone(),
                    sessions,
                })
                .collect(),
        }
    }

    pub fn human(&self) -> String {
        let mut lines = vec![format!(
            "sessions examined: {}, judged: {}, not judged: {}",
            self.sessions_examined,
            self.sessions_judged,
            self.sessions_examined - self.sessions_judged
        )];
        lines.extend(
            self.not_judged
                .iter()
                .map(|not| format!("  {}: {}", not.reason.human(), not.sessions)),
        );
        lines.join("\n")
    }
}

pub(crate) fn of_the_list(
    calls: &Calls,
    findings: &[Findings<'_>],
) -> (Coverage, Vec<UnjudgedSession>) {
    let mut by_session: BTreeMap<(Session, Reason), BTreeSet<Kind>> = BTreeMap::new();
    for found in findings {
        let not_judged = found.not_judged(&found.matched);
        for not in not_judged
            .into_iter()
            .filter(|(_, reason)| *reason != Reason::ResultsUnknown)
        {
            by_session.entry(not).or_default().insert(found.kind);
        }
    }
    let sessions: BTreeSet<Session> = by_session.keys().map(|(session, _)| *session).collect();
    let coverage = Coverage::new(
        calls.sessions.len(),
        sessions.len(),
        by_session.keys().map(|(_, reason)| reason),
    );
    let logged: HashMap<Session, &SessionCalls> = calls
        .sessions
        .iter()
        .map(|session| (session.session, session))
        .collect();
    let unjudged = by_session
        .into_iter()
        .map(|((session, reason), not_judged_by)| {
            let of_session = logged.get(&session);
            UnjudgedSession {
                opened_session: calls.opened_session(session),
                unit_title: session
                    .key
                    .unit()
                    .and_then(|unit| calls.unit_titles.get(&unit).cloned()),
                unit: session.key.unit(),
                attempt: session.key.attempt(),
                job: session.key.job(),
                step: session.step,
                reason,
                calls_logged: of_session.map_or(0, |session| session.calls.len()),
                calls_ran: of_session.and_then(|session| session.calls_ran),
                not_judged_by: not_judged_by.into_iter().collect(),
            }
        })
        .collect();
    (coverage, unjudged)
}

impl UnjudgedSession {
    fn human(&self) -> String {
        let session = session_in_words(
            self.opened_session.as_deref(),
            self.unit_title.as_deref(),
            self.unit,
            self.attempt,
            self.job,
        );
        let ran = self
            .calls_ran
            .map_or_else(|| String::from("an unknown number"), |ran| ran.to_string());
        let kinds: Vec<&str> = self
            .not_judged_by
            .iter()
            .map(|kind| kind.as_str())
            .collect();
        format!(
            "  {session}: {}; {} of {ran} calls logged; not judged for {}",
            self.reason.human(),
            self.calls_logged,
            kinds.join(", ")
        )
    }
}

pub(crate) fn session_in_words(
    opened: Option<&str>,
    title: Option<&str>,
    unit: Option<i64>,
    attempt: Option<i64>,
    job: Option<i64>,
) -> String {
    let unit = match unit {
        Some(unit) => format!("{} (unit {unit})", title.unwrap_or("no unit in the store")),
        None => opened.map_or_else(
            || String::from("a session in no unit"),
            |id| format!("session {id}, which someone opened"),
        ),
    };
    let attempt = attempt
        .map(|attempt| format!(", attempt {attempt}"))
        .unwrap_or_default();
    let job = job.map(|job| format!(", job {job}")).unwrap_or_default();
    format!("{unit}{attempt}{job}")
}

pub(crate) fn unjudged_in_words(unjudged: &[UnjudgedSession]) -> Option<String> {
    if unjudged.is_empty() {
        return None;
    }
    let mut lines = vec![String::from("sessions not judged by every detector:")];
    lines.extend(unjudged.iter().take(MAX_NAMED).map(UnjudgedSession::human));
    let left = unjudged.len().saturating_sub(MAX_NAMED);
    if left > 0 {
        lines.push(format!("  and {left} more, which --json lists"));
    }
    Some(lines.join("\n"))
}
