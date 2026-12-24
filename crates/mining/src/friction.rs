use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;
use sha2::{Digest, Sha256};
use wf::report::{nearest_rank, one_line};

use crate::calls::{Call, Calls, Session};
use crate::check_reruns::CheckReruns;
use crate::detectors::DETECTORS;
use crate::empty_inputs::EmptyInput;
use crate::judged::{
    Coverage, Findings, UnjudgedSession, of_the_list, session_in_words, unjudged_in_words,
};
use crate::looks::{LookedInOn, looks_in_words};
use crate::offered_commands::{self, OfferedCommandUse};
use crate::owners::OwnerSessions;
use crate::sleep_poll;

pub const MAX_EXAMPLES: usize = 5;
const HASH_BYTES: usize = 4;
pub(crate) const HASH_DIGITS: usize = 2 * HASH_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Command,
    InlineScript,
    Read,
    Request,
    Detour,
    EmptyInput,
    SharedFix,
    GateFailure,
    ReviewFinding,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Command => "command",
            Kind::InlineScript => "inline-script",
            Kind::Read => "read",
            Kind::Request => "request",
            Kind::Detour => "detour",
            Kind::EmptyInput => "empty-input",
            Kind::SharedFix => "shared-fix",
            Kind::GateFailure => "gate-failure",
            Kind::ReviewFinding => "review-finding",
        }
    }

    pub(crate) fn names(self, name: &str) -> bool {
        name.split_once(':')
            .is_some_and(|(kind, _)| kind == self.as_str())
    }

    fn fewest_calls(self, shape: &str) -> usize {
        if self.is_sleep_poll(shape) { 1 } else { 2 }
    }

    fn is_sleep_poll(self, shape: &str) -> bool {
        self == Kind::Detour && shape == sleep_poll::DETOUR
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
pub struct InSession {
    pub unit_title: Option<String>,
    pub unit: Option<i64>,
    pub attempt: Option<i64>,
    pub job: Option<i64>,
    pub run: usize,
    pub loops: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Detour {
    pub median_calls: f64,
    pub median_share_of_calls_before_first_edit: f64,
}

impl Detour {
    pub(crate) fn of(calls_and_all_before_first_edit: &[(usize, usize)]) -> Option<Detour> {
        let median = |value: fn(&(usize, usize)) -> f64| {
            let mut values: Vec<f64> = calls_and_all_before_first_edit.iter().map(value).collect();
            values.sort_by(f64::total_cmp);
            nearest_rank(&values, 0.5)
        };
        (!calls_and_all_before_first_edit.is_empty()).then(|| Detour {
            median_calls: median(|(calls, _)| *calls as f64),
            median_share_of_calls_before_first_edit: median(|(calls, all)| {
                *calls as f64 / *all as f64
            }),
        })
    }

    fn human(&self) -> String {
        format!(
            "median in a session that took it: {} calls, {:.0}% of its calls before the first edit",
            self.median_calls,
            self.median_share_of_calls_before_first_edit * 100.0
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Friction {
    pub title: String,
    pub name: String,
    pub kind: Kind,
    pub sessions: usize,
    pub units: usize,
    pub calls: usize,
    #[serde(flatten)]
    pub coverage: Coverage,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub loops_by_session: Vec<InSession>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detour: Option<Detour>,
    pub examples: Vec<Example>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FrictionList {
    #[serde(flatten)]
    pub coverage: Coverage,
    pub friction: Vec<Friction>,
    pub offered_commands: Vec<OfferedCommandUse>,
    pub unjudged: Vec<UnjudgedSession>,
    pub looked_in_on_while_running: Vec<LookedInOn>,
    pub owner_sessions: OwnerSessions,
    pub check_reruns: CheckReruns,
    pub empty_inputs: Vec<EmptyInput>,
}

pub fn friction(calls: &Calls) -> FrictionList {
    let findings: Vec<Findings<'_>> = DETECTORS
        .iter()
        .map(|detector| Findings::of(detector, calls))
        .collect();
    let examined = calls.sessions.len();
    let mut friction: Vec<Friction> = findings
        .iter()
        .flat_map(|found| {
            found
                .by_shape
                .iter()
                .filter(|(shape, behind)| {
                    found.detour.is_some() || behind.len() >= found.kind.fewest_calls(shape)
                })
                .map(|(shape, behind)| {
                    let coverage = found.coverage(behind, examined);
                    Friction::new(
                        found.kind,
                        shape.clone(),
                        behind,
                        coverage,
                        found.detour,
                        &calls.unit_titles,
                    )
                })
        })
        .collect();
    friction.sort_by(|a, b| {
        (b.sessions, b.units, b.calls)
            .cmp(&(a.sessions, a.units, a.calls))
            .then_with(|| (&a.title, a.kind).cmp(&(&b.title, b.kind)))
    });
    let offered_commands = offered_commands::uses(calls, |session| {
        DETECTORS
            .iter()
            .zip(&findings)
            .filter(|(detector, _)| detector.reads_offer)
            .all(|(_, found)| found.judges(session))
    });
    let (coverage, unjudged) = of_the_list(calls, &findings);
    FrictionList {
        coverage,
        friction,
        offered_commands,
        unjudged,
        looked_in_on_while_running: calls.looked_in_on_while_running.clone(),
        owner_sessions: calls.owner_sessions.clone(),
        check_reruns: calls.check_reruns.clone(),
        empty_inputs: calls.empty_inputs.clone(),
    }
}

pub(crate) fn name_of(kind: Kind, shape: &str) -> String {
    if matches!(kind, Kind::Detour | Kind::EmptyInput) {
        return format!("{}:{shape}", kind.as_str());
    }
    let hash: String = Sha256::digest(shape.as_bytes())
        .iter()
        .take(HASH_BYTES)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}:{hash}", kind.as_str())
}

pub(crate) fn title_of(kind: Kind, shape: String) -> String {
    if kind.is_sleep_poll(&shape) {
        String::from(sleep_poll::TITLE)
    } else {
        shape
    }
}

fn loops_by_session(behind: &[&Call], unit_titles: &HashMap<i64, String>) -> Vec<InSession> {
    let mut loops: BTreeMap<Session, usize> = BTreeMap::new();
    for call in behind {
        *loops.entry(call.session).or_default() += 1;
    }
    let mut sessions: Vec<InSession> = loops
        .into_iter()
        .map(|(session, loops)| InSession {
            unit_title: session
                .key
                .unit()
                .and_then(|unit| unit_titles.get(&unit).cloned()),
            unit: session.key.unit(),
            attempt: session.key.attempt(),
            job: session.key.job(),
            run: session.run,
            loops,
        })
        .collect();
    sessions.sort_by_key(|session| Reverse(session.loops));
    sessions
}

pub(crate) fn one_per_session_first<'a>(behind: &[&'a Call], most: usize) -> Vec<&'a Call> {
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
        .take(most)
        .map(|(_, call)| call)
        .collect()
}

impl Friction {
    pub fn new(
        kind: Kind,
        shape: String,
        behind: &[&Call],
        coverage: Coverage,
        detour: Option<Detour>,
        unit_titles: &HashMap<i64, String>,
    ) -> Friction {
        let sessions: BTreeSet<Session> = behind.iter().map(|call| call.session).collect();
        let units: BTreeSet<i64> = sessions
            .iter()
            .filter_map(|session| session.key.unit())
            .collect();
        Friction {
            name: name_of(kind, &shape),
            loops_by_session: if kind.is_sleep_poll(&shape) {
                loops_by_session(behind, unit_titles)
            } else {
                Vec::new()
            },
            title: title_of(kind, shape),
            kind,
            sessions: sessions.len(),
            units: units.len(),
            calls: behind.len(),
            coverage,
            detour,
            examples: one_per_session_first(behind, MAX_EXAMPLES)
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
                "sessions: {} of {} judged, units: {}, calls: {}",
                self.sessions, self.coverage.sessions_judged, self.units, self.calls
            ),
            self.coverage.human(),
        ];
        if !self.loops_by_session.is_empty() {
            lines.push(String::from("loops per session:"));
            lines.extend(self.loops_by_session.iter().map(InSession::human));
        }
        lines.extend(self.detour.as_ref().map(Detour::human));
        lines.push(String::from("examples:"));
        lines.extend(self.examples.iter().map(Example::human));
        lines.join("\n")
    }
}

impl InSession {
    fn human(&self) -> String {
        let session = session_in_words(
            self.unit_title.as_deref(),
            self.unit,
            self.attempt,
            self.job,
        );
        format!("  {session}: {}", self.loops)
    }
}

impl Example {
    fn human(&self) -> String {
        format!(
            "  {}, call {}\n    {}: {}",
            session_in_words(
                self.unit_title.as_deref(),
                self.unit,
                self.attempt,
                self.job
            ),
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
        let owners = self.owner_sessions.human();
        let looks = looks_in_words(&self.looked_in_on_while_running);
        let mut sections = match (self.coverage.sessions_examined, &looks, &owners) {
            (0, Some(_), _) => vec![String::from(
                "no calls of a lane or reviewer session are logged in this period",
            )],
            (0, None, None) => vec![String::from("no sessions in this period")],
            (0, None, Some(_)) => {
                vec![String::from("no lane or reviewer sessions in this period")]
            }
            _ => {
                let mut judged = vec![self.coverage.human(), self.table()];
                judged.extend(self.friction.iter().filter_map(|friction| {
                    let detour = friction.detour?;
                    Some(format!("{}, {}", friction.name, detour.human()))
                }));
                judged.extend(offered_commands::in_words(&self.offered_commands));
                judged.extend(unjudged_in_words(&self.unjudged));
                judged
            }
        };
        sections.extend(looks);
        std::iter::once(sections.join("\n"))
            .chain(self.check_reruns.in_the_list())
            .chain(self.empty_inputs.iter().map(EmptyInput::in_the_list))
            .chain(owners)
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn table(&self) -> String {
        if self.friction.is_empty() {
            return String::from("nothing recurs in the sessions judged");
        }
        let mut rows = vec![["SESSIONS", "UNITS", "CALLS", "TITLE", "NAME"].map(String::from)];
        rows.extend(self.friction.iter().map(|friction| {
            [
                format!(
                    "{} of {}",
                    friction.sessions, friction.coverage.sessions_judged
                ),
                friction.units.to_string(),
                friction.calls.to_string(),
                one_line(&friction.title),
                friction.name.clone(),
            ]
        }));
        wf::table(&rows)
    }
}
