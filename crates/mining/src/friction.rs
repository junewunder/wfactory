use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use serde::Serialize;
use sha2::{Digest, Sha256};
use strum::EnumIter;
use wf::report::{nearest_rank, one_line};

use crate::call_failures::{WorkedNext, worked_next};
use crate::calls::{Call, Calls, Session};
use crate::check_reruns::CheckReruns;
use crate::detectors::DETECTORS;
use crate::empty_inputs::EmptyInput;
use crate::everyday::is_everyday;
use crate::judged::{
    Coverage, Findings, UnjudgedSession, of_the_list, session_in_words, unjudged_in_words,
};
use crate::looks::{LookedInOn, looks_in_words};
use crate::offered_commands::{self, OfferedCommandUse};
use crate::opened::{ByGroup, Groups, InGroup, Picked};
use crate::owners::OwnerSessions;
use crate::sleep_poll;
use crate::state_lookups::{STATE_LOOKUP, StateLookups};

pub const MAX_EXAMPLES: usize = 5;
const EXAMPLE_CHARS: usize = lane::BASH_COMMAND_CHARS;
const HASH_BYTES: usize = 4;
pub(crate) const HASH_DIGITS: usize = 2 * HASH_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, EnumIter)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Command,
    InlineScript,
    Read,
    Request,
    Detour,
    CallFailure,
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
            Kind::CallFailure => "call-failure",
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_session: Option<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_session: Option<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_group: Option<ByGroup>,
    pub units: usize,
    pub calls: usize,
    #[serde(flatten)]
    pub coverage: Coverage,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub loops_by_session: Vec<InSession>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detour: Option<Detour>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_lookups: Option<StateLookups>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worked_next: Option<WorkedNext>,
    pub examples: Vec<Example>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FrictionList {
    #[serde(skip)]
    pub picked: Picked,
    #[serde(flatten)]
    pub coverage: Coverage,
    pub friction: Vec<Friction>,
    pub offered_commands: Vec<OfferedCommandUse>,
    pub unjudged: Vec<UnjudgedSession>,
    pub sessions_without_results: usize,
    pub looked_in_on_while_running: Vec<LookedInOn>,
    pub owner_sessions: OwnerSessions,
    pub check_reruns: CheckReruns,
    pub empty_inputs: Vec<EmptyInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_transcripts_at: Option<PathBuf>,
}

pub fn friction(calls: &Calls) -> FrictionList {
    let mut found = friction_and_the_everyday(calls);
    found
        .friction
        .retain(|friction| !is_everyday(friction.kind, &friction.title));
    found
}

pub fn friction_and_the_everyday(calls: &Calls) -> FrictionList {
    let findings: Vec<Findings<'_>> = DETECTORS
        .iter()
        .map(|detector| Findings::of(detector, calls))
        .collect();
    let groups = Groups::of(
        calls.picked,
        &calls.opened,
        calls.sessions.iter().map(|session| session.session),
    );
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
                    Friction::of(calls, found, shape.clone(), behind, groups.as_ref())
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
        picked: calls.picked,
        coverage,
        friction,
        offered_commands,
        unjudged,
        sessions_without_results: findings.iter().map(Findings::without_results).sum(),
        looked_in_on_while_running: calls.looked_in_on_while_running.clone(),
        owner_sessions: calls.owner_sessions.clone(),
        check_reruns: calls.check_reruns.clone(),
        empty_inputs: calls.empty_inputs.clone(),
        no_transcripts_at: None,
    }
}

pub(crate) fn name_of(kind: Kind, shape: &str) -> String {
    if matches!(kind, Kind::Detour | Kind::EmptyInput) {
        return format!("{}:{shape}", kind.as_str());
    }
    hashed_name_of(kind, shape)
}

pub(crate) fn hashed_name_of(kind: Kind, shape: &str) -> String {
    let hash: String = hash_of(shape)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}:{hash}", kind.as_str())
}

pub(crate) fn hash_of(shape: &str) -> [u8; HASH_BYTES] {
    let whole = Sha256::digest(shape.as_bytes());
    std::array::from_fn(|at| whole[at])
}

pub(crate) fn id_of(kind: Kind, name: &str, title: &str) -> String {
    if kind == Kind::EmptyInput {
        hashed_name_of(kind, &one_line(title))
    } else {
        name.to_owned()
    }
}

pub(crate) fn title_of(kind: Kind, shape: String) -> String {
    if kind.is_sleep_poll(&shape) {
        String::from(sleep_poll::TITLE)
    } else {
        shape
    }
}

fn loops_by_session(calls: &Calls, behind: &[&Call]) -> Vec<InSession> {
    let mut loops: BTreeMap<Session, usize> = BTreeMap::new();
    for call in behind {
        *loops.entry(call.session).or_default() += 1;
    }
    let mut sessions: Vec<InSession> = loops
        .into_iter()
        .map(|(session, loops)| InSession {
            opened_session: calls.opened_session(session),
            unit_title: session
                .key
                .unit()
                .and_then(|unit| calls.unit_titles.get(&unit).cloned()),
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
    fn of(
        calls: &Calls,
        found: &Findings<'_>,
        shape: String,
        behind: &[&Call],
        groups: Option<&Groups<'_>>,
    ) -> Friction {
        let kind = found.kind;
        let sessions: BTreeSet<Session> = behind.iter().map(|call| call.session).collect();
        let not_judged = found.not_judged(&sessions);
        Friction {
            name: name_of(kind, &shape),
            loops_by_session: if kind.is_sleep_poll(&shape) {
                loops_by_session(calls, behind)
            } else {
                Vec::new()
            },
            state_lookups: (kind == Kind::Detour && shape == STATE_LOOKUP).then(|| {
                StateLookups::of(calls, behind, |session| !not_judged.contains_key(&session))
            }),
            title: title_of(kind, shape),
            kind,
            sessions: sessions.len(),
            by_group: groups.map(|groups| groups.count(sessions.iter(), not_judged.keys())),
            units: calls.units_among(&sessions).len(),
            calls: behind.len(),
            coverage: Coverage::new(calls.sessions.len(), not_judged.len(), not_judged.values()),
            detour: found.detour,
            worked_next: (kind == Kind::CallFailure)
                .then(|| worked_next(calls, behind))
                .flatten(),
            examples: one_per_session_first(behind, MAX_EXAMPLES)
                .into_iter()
                .map(|call| Example {
                    opened_session: calls.opened_session(call.session),
                    unit_title: call
                        .session
                        .key
                        .unit()
                        .and_then(|unit| calls.unit_titles.get(&unit).cloned()),
                    unit: call.session.key.unit(),
                    attempt: call.session.key.attempt(),
                    job: call.session.key.job(),
                    n: call.logged.n,
                    tool: call.logged.tool.clone(),
                    input: call.logged.input.chars().take(EXAMPLE_CHARS).collect(),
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
        ];
        lines.extend(self.by_group.map(ByGroup::human));
        lines.push(self.coverage.human());
        if !self.loops_by_session.is_empty() {
            lines.push(String::from("loops per session:"));
            lines.extend(self.loops_by_session.iter().map(InSession::human));
        }
        lines.extend(self.detour.as_ref().map(Detour::human));
        lines.extend(self.state_lookups.as_ref().map(StateLookups::human));
        lines.extend(
            self.worked_next
                .as_ref()
                .map(|next| next.human(self.sessions)),
        );
        lines.push(String::from("examples:"));
        lines.extend(self.examples.iter().map(Example::human));
        lines.join("\n")
    }
}

impl InSession {
    fn human(&self) -> String {
        let session = session_in_words(
            self.opened_session.as_deref(),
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
                self.opened_session.as_deref(),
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
        let lanes = self.picked == Picked::Lanes;
        let mut sections = match (self.coverage.sessions_examined, &looks, &owners) {
            (0, looks, owners) if !lanes && (looks.is_some() || owners.is_some()) => {
                vec![String::from(match self.picked {
                    Picked::Opened => "no session someone opened has a transcript in this period",
                    _ => "no session has logged calls or a transcript in this period",
                })]
            }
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
                judged.extend(self.friction.iter().filter_map(|friction| {
                    let looked = friction.state_lookups.as_ref()?;
                    Some(format!("{}, {}", friction.name, looked.human()))
                }));
                judged.extend(self.friction.iter().filter_map(|friction| {
                    let next = friction.worked_next.as_ref()?;
                    Some(format!(
                        "{}, {}",
                        friction.name,
                        next.human(friction.sessions)
                    ))
                }));
                judged.extend(offered_commands::in_words(&self.offered_commands));
                judged.extend(unjudged_in_words(&self.unjudged));
                if !lanes && self.sessions_without_results > 0 {
                    judged.push(format!(
                        "sessions not judged for {}, since the log keeps no results of calls: {}",
                        Kind::CallFailure.as_str(),
                        self.sessions_without_results
                    ));
                }
                judged
            }
        };
        sections.extend(looks);
        std::iter::once(sections.join("\n"))
            .chain(self.check_reruns.in_the_list())
            .chain(self.empty_inputs.iter().map(EmptyInput::in_the_list))
            .chain(owners)
            .chain(self.no_transcripts_at.as_ref().map(|folder| {
                format!(
                    "sessions someone opened are not known: Claude Code keeps their transcripts in {}, which does not exist",
                    folder.display()
                )
            }))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn table(&self) -> String {
        if self.friction.is_empty() {
            return String::from("nothing recurs in the sessions judged");
        }
        let lines = |cells: [String; 5], by_group: Option<[String; 2]>| -> Vec<String> {
            let [sessions, rest @ ..] = cells;
            [sessions]
                .into_iter()
                .chain(by_group.into_iter().flatten())
                .chain(rest)
                .collect()
        };
        let grouped = (self.picked == Picked::Both).then(|| ["LANES", "OPENED"].map(String::from));
        let mut rows = vec![lines(
            ["SESSIONS", "UNITS", "CALLS", "TITLE", "NAME"].map(String::from),
            grouped,
        )];
        rows.extend(self.friction.iter().map(|friction| {
            lines(
                [
                    format!(
                        "{} of {}",
                        friction.sessions, friction.coverage.sessions_judged
                    ),
                    friction.units.to_string(),
                    friction.calls.to_string(),
                    one_line(&friction.title),
                    friction.name.clone(),
                ],
                friction
                    .by_group
                    .map(|groups| [groups.lanes, groups.opened].map(InGroup::human)),
            )
        }));
        wf::table(&rows)
    }
}
