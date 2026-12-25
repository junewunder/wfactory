use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::str::FromStr;

use anyhow::{Context, bail, ensure};
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use serde::Serialize;
use wf::report::one_line;

use crate::calls::{Calls, Session, SessionCalls, StateLog};
use crate::check_reruns::CHECK_RERUN_UNCHANGED;
use crate::count::FrictionName;
use crate::friction::{Kind, name_of, title_of};
use crate::judged::{Coverage, Reason};
use crate::offered::{OfferKind, Uses, counted};
use crate::offers::once_each;
use crate::opened::{ByGroup, Groups};

const MAX_BUILDS_NAMED: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Period {
    pub from: Timestamp,
    pub to: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sides {
    Periods { before: Period, after: Period },
    Builds { before: String, after: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolName {
    kind: Option<OfferKind>,
    name: String,
}

#[derive(Debug, Clone)]
pub struct Asked {
    pub friction: FrictionName,
    pub sides: Sides,
    pub tool: Option<ToolName>,
    pub min_sessions: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    TooFewSessionsToSay,
    Gone,
    StillThere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolVerdict {
    Used,
    NotUsed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SideOf {
    Period(Period),
    Build(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolSide {
    #[serde(flatten)]
    pub coverage: Coverage,
    pub sessions_offered: usize,
    pub sessions_called: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Side {
    #[serde(flatten)]
    pub of: SideOf,
    #[serde(flatten)]
    pub coverage: Coverage,
    pub sessions: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_group: Option<ByGroup>,
    pub units: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolSide>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolRead {
    pub kind: OfferKind,
    pub name: String,
    pub verdict: ToolVerdict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Comparison {
    pub title: String,
    pub name: String,
    pub kind: Kind,
    pub min_sessions: usize,
    pub verdict: Verdict,
    pub before: Side,
    pub after: Side,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolRead>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sessions_of_unknown_build: Option<usize>,
}

fn parse_time(text: &str) -> Result<Timestamp, String> {
    if let Ok(instant) = text.parse::<Timestamp>() {
        return Ok(instant);
    }
    let on: DateTime = text.parse().map_err(|_| {
        format!("{text:?} is not a time: give a date such as 2026-12-10, or a date and time such as 2026-12-10T07:30")
    })?;
    on.to_zoned_datetime(TimeZone::system())
        .map(|zoned| zoned.timestamp())
        .map_err(|error| format!("cannot place {text}: {error}"))
}

impl FromStr for Period {
    type Err = String;

    fn from_str(text: &str) -> Result<Period, String> {
        let (from, to) = text.split_once("..").ok_or_else(|| {
            format!("{text:?} is not a period: write FROM..TO, such as 2026-12-01..2026-12-08")
        })?;
        let period = Period {
            from: parse_time(from)?,
            to: parse_time(to)?,
        };
        if period.from >= period.to {
            return Err(format!(
                "{text} holds no time: FROM must be earlier than TO"
            ));
        }
        Ok(period)
    }
}

impl std::fmt::Display for Period {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}..{}", self.from, self.to)
    }
}

impl Period {
    fn holds(&self, at_micros: i64) -> bool {
        (self.from.as_microsecond()..self.to.as_microsecond()).contains(&at_micros)
    }
}

impl FromStr for ToolName {
    type Err = std::convert::Infallible;

    fn from_str(text: &str) -> Result<ToolName, Self::Err> {
        let of_a_kind = text.split_once(':').and_then(|(kind, name)| {
            let kind = OfferKind::ALL.into_iter().find(|it| it.as_str() == kind)?;
            Some((kind, name))
        });
        Ok(match of_a_kind {
            Some((kind, name)) => ToolName {
                kind: Some(kind),
                name: name.to_owned(),
            },
            None => ToolName {
                kind: None,
                name: text.to_owned(),
            },
        })
    }
}

pub(crate) fn counts_no_sessions(name: &str) -> bool {
    name == name_of(Kind::Detour, CHECK_RERUN_UNCHANGED)
        || name.starts_with(&name_of(Kind::EmptyInput, ""))
        || Kind::GateFailure.names(name)
        || Kind::ReviewFinding.names(name)
}

pub(crate) fn parse_friction(text: &str) -> Result<FrictionName, String> {
    if counts_no_sessions(text) {
        return Err(format!(
            "{text} counts gathers, check runs, failed gate steps or review findings, not sessions, so there are no sessions to compare: read it with friction show {text}"
        ));
    }
    text.parse()
        .map_err(|error: crate::NoFrictionName| error.to_string())
}

type UsesBySession = HashMap<Session, Result<Uses, Reason>>;

struct Tool {
    offer: (OfferKind, String),
    uses: UsesBySession,
}

impl Tool {
    fn named(asked: &ToolName, uses: UsesBySession) -> anyhow::Result<Tool> {
        let kinds: BTreeSet<OfferKind> = uses
            .values()
            .flatten()
            .flat_map(BTreeMap::keys)
            .filter(|(kind, name)| {
                *name == asked.name && asked.kind.is_none_or(|wanted| wanted == *kind)
            })
            .map(|(kind, _)| *kind)
            .collect();
        let name = &asked.name;
        let mut found = kinds.iter();
        let kind = match (found.next(), found.next()) {
            (Some(kind), None) => *kind,
            (Some(_), Some(_)) => {
                let ways: Vec<String> = kinds
                    .iter()
                    .map(|kind| format!("--tool {}:{name}", kind.as_str()))
                    .collect();
                bail!(
                    "sessions were offered {name} as more than one kind: say which with {}",
                    ways.join(" or ")
                )
            }
            (None, _) => {
                let what = asked.kind.map_or("check, job or tool", OfferKind::as_str);
                bail!(
                    "no session in the log is known to have been offered a {what} named {name}: friction offered shows every name"
                )
            }
        };
        Ok(Tool {
            offer: (kind, name.clone()),
            uses,
        })
    }

    fn on(&self, sessions: &[&SessionCalls]) -> ToolSide {
        let mut not_judged = Vec::new();
        let (mut sessions_offered, mut sessions_called) = (0, 0);
        for logged in sessions {
            match self.uses.get(&logged.session) {
                Some(Ok(uses)) => {
                    if let Some(calls) = uses.get(&self.offer) {
                        sessions_offered += 1;
                        sessions_called += usize::from(calls.count > 0);
                    }
                }
                Some(Err(reason)) => not_judged.push(reason),
                None => not_judged.push(&Reason::OfferUnknown),
            }
        }
        ToolSide {
            coverage: Coverage::new(sessions.len(), not_judged.len(), not_judged.iter().copied()),
            sessions_offered,
            sessions_called,
        }
    }
}

fn build_that_begins_with(
    digits: &str,
    sessions: &[&SessionCalls],
    builds: &HashMap<Session, String>,
) -> anyhow::Result<String> {
    let mut last_ran: BTreeMap<&str, i64> = BTreeMap::new();
    for logged in sessions {
        if let Some(build) = builds.get(&logged.session) {
            let last = last_ran.entry(build).or_insert(logged.last_at_micros);
            *last = (*last).max(logged.last_at_micros);
        }
    }
    let mut latest_first: Vec<(&str, i64)> = last_ran.into_iter().collect();
    latest_first.sort_by_key(|(_, last)| std::cmp::Reverse(*last));
    let matching: Vec<&str> = latest_first
        .iter()
        .map(|(build, _)| *build)
        .filter(|build| !digits.is_empty() && build.starts_with(digits))
        .collect();
    match matching.as_slice() {
        [build] => Ok((*build).to_owned()),
        [] => {
            let known: Vec<&str> = latest_first
                .iter()
                .take(MAX_BUILDS_NAMED)
                .map(|(build, _)| shown(build))
                .collect();
            let known = if known.is_empty() {
                String::from("no logged session has a known build")
            } else {
                format!("the latest that did are {}", known.join(", "))
            };
            bail!("no logged session ran on a wf build that begins with {digits:?}: {known}")
        }
        several => bail!(
            "{} wf builds begin with {digits}: give more digits of {}",
            several.len(),
            several.join(" or ")
        ),
    }
}

fn shown(build: &str) -> &str {
    build.get(..os::BUILD_SHOWN_DIGITS).unwrap_or(build)
}

impl Sides {
    fn resolved(
        &self,
        sessions: &[&SessionCalls],
        builds: &HashMap<Session, String>,
    ) -> anyhow::Result<(SideOf, SideOf)> {
        match self {
            Sides::Periods { before, after } => {
                ensure!(
                    before.to <= after.from,
                    "the period before ends at {} and the period after starts at {}: the first must end before the second starts, or a session could count on both sides",
                    before.to,
                    after.from
                );
                Ok((SideOf::Period(*before), SideOf::Period(*after)))
            }
            Sides::Builds { before, after } => {
                let before = build_that_begins_with(before, sessions, builds)?;
                let after = build_that_begins_with(after, sessions, builds)?;
                ensure!(
                    before != after,
                    "both sides are wf build {}: name two builds to compare",
                    shown(&before)
                );
                Ok((SideOf::Build(before), SideOf::Build(after)))
            }
        }
    }
}

impl StateLog {
    pub fn compare(&self, asked: &Asked, owner_jobs: &[String]) -> anyhow::Result<Comparison> {
        self.compare_in(&self.calls(None, owner_jobs)?, asked)
    }

    pub fn compare_in(&self, calls: &Calls, asked: &Asked) -> anyhow::Result<Comparison> {
        let sessions: Vec<&SessionCalls> = once_each(&calls.sessions).collect();
        let by_build = matches!(asked.sides, Sides::Builds { .. });
        let builds = if by_build {
            self.known_builds(&calls.sessions)?
        } else {
            HashMap::new()
        };
        let (before, after) = asked.sides.resolved(&sessions, &builds)?;
        let name = asked.friction.as_str();
        let found = asked.friction.findings(calls);
        let (shape, behind) = asked.friction.shape_in(&found).with_context(|| {
            format!("no session in the log has {name}: friction list shows every name")
        })?;
        let with_it: BTreeSet<Session> = behind.iter().map(|call| call.session).collect();
        let not_judged = found.not_judged(&with_it);
        let tool = match &asked.tool {
            Some(tool) => {
                let offers = self.tool_offers()?;
                let uses = sessions
                    .iter()
                    .map(|logged| {
                        let offered = calls.offers.get(&logged.session);
                        (logged.session, offers.uses(logged, offered))
                    })
                    .collect();
                Some(Tool::named(tool, uses)?)
            }
            None => None,
        };
        let side = |of: SideOf| {
            let on_it: Vec<&SessionCalls> = sessions
                .iter()
                .copied()
                .filter(|logged| match &of {
                    SideOf::Period(period) => period.holds(logged.last_at_micros),
                    SideOf::Build(build) => builds.get(&logged.session) == Some(build),
                })
                .collect();
            let reasons: Vec<&Reason> = on_it
                .iter()
                .filter_map(|logged| not_judged.get(&logged.session))
                .collect();
            let took_it: BTreeSet<Session> = on_it
                .iter()
                .map(|logged| logged.session)
                .filter(|session| with_it.contains(session))
                .collect();
            let groups = Groups::of(
                calls.picked,
                &calls.opened,
                on_it.iter().map(|logged| logged.session),
            );
            let unread = on_it
                .iter()
                .map(|logged| &logged.session)
                .filter(|session| not_judged.contains_key(session));
            Side {
                of,
                coverage: Coverage::new(on_it.len(), reasons.len(), reasons.iter().copied()),
                sessions: took_it.len(),
                by_group: groups.map(|groups| groups.count(took_it.iter(), unread)),
                units: calls.units_among(&took_it).len(),
                tool: tool.as_ref().map(|tool| tool.on(&on_it)),
            }
        };
        let (before, after) = (side(before), side(after));
        Ok(Comparison {
            title: title_of(found.kind, shape.to_owned()),
            name: name.to_owned(),
            kind: found.kind,
            min_sessions: asked.min_sessions,
            verdict: Verdict::of(&before, &after, asked.min_sessions),
            tool: tool.map(|tool| ToolRead {
                kind: tool.offer.0,
                name: tool.offer.1,
                verdict: ToolVerdict::of(&after),
            }),
            sessions_of_unknown_build: by_build.then(|| {
                sessions
                    .iter()
                    .filter(|logged| !builds.contains_key(&logged.session))
                    .count()
            }),
            before,
            after,
        })
    }
}

impl Verdict {
    fn of(before: &Side, after: &Side, min_sessions: usize) -> Verdict {
        let fewest = before
            .coverage
            .sessions_judged
            .min(after.coverage.sessions_judged);
        if fewest < min_sessions {
            Verdict::TooFewSessionsToSay
        } else if after.sessions == 0 {
            Verdict::Gone
        } else {
            Verdict::StillThere
        }
    }

    pub fn human(self) -> &'static str {
        match self {
            Verdict::TooFewSessionsToSay => "too few sessions to say",
            Verdict::Gone => "gone",
            Verdict::StillThere => "still there",
        }
    }
}

impl ToolVerdict {
    fn of(after: &Side) -> ToolVerdict {
        match &after.tool {
            Some(tool) if tool.sessions_called > 0 => ToolVerdict::Used,
            _ => ToolVerdict::NotUsed,
        }
    }

    pub fn human(self) -> &'static str {
        match self {
            ToolVerdict::Used => "used",
            ToolVerdict::NotUsed => "not used",
        }
    }
}

impl SideOf {
    fn human(&self) -> String {
        match self {
            SideOf::Period(Period { from, to }) => format!("{from} to {to}"),
            SideOf::Build(build) => format!("wf build {}", shown(build)),
        }
    }
}

fn indented(text: &str) -> impl Iterator<Item = String> {
    text.lines().map(|line| format!("  {line}"))
}

impl Side {
    fn human(&self, which: &str, tool: Option<&ToolRead>) -> Vec<String> {
        let mut lines = vec![
            format!("{which}, {}:", self.of.human()),
            format!(
                "  sessions with it: {} of {} judged, units: {}",
                self.sessions, self.coverage.sessions_judged, self.units
            ),
        ];
        lines.extend(
            self.by_group
                .iter()
                .flat_map(|groups| indented(&groups.human()).collect::<Vec<_>>()),
        );
        lines.extend(indented(&self.coverage.human()));
        if let (Some(read), Some(side)) = (tool, &self.tool) {
            lines.push(format!(
                "  {} {}: called in {} of {} offered it",
                read.kind.as_str(),
                read.name,
                side.sessions_called,
                counted(side.sessions_offered, "session")
            ));
            lines.extend(side.coverage.not_judged.iter().map(|not| {
                format!(
                    "    not known for {}: {}",
                    counted(not.sessions, "session"),
                    not.reason.human()
                )
            }));
        }
        lines
    }
}

impl Comparison {
    pub fn human(&self) -> String {
        let tool = self.tool.as_ref();
        let mut lines = vec![format!("{} ({})", one_line(&self.title), self.name)];
        lines.extend(self.before.human("before", tool));
        lines.extend(self.after.human("after", tool));
        if let Some(unknown) = self
            .sessions_of_unknown_build
            .filter(|unknown| *unknown > 0)
        {
            lines.push(format!(
                "on neither side, wf build unknown: {}",
                counted(unknown, "session")
            ));
        }
        lines.push(match self.verdict {
            Verdict::TooFewSessionsToSay => format!(
                "verdict: {} (needs {} judged on each side)",
                self.verdict.human(),
                self.min_sessions
            ),
            Verdict::Gone if self.before.sessions == 0 => format!(
                "verdict: {} (no judged session before had it either)",
                self.verdict.human()
            ),
            _ => format!("verdict: {}", self.verdict.human()),
        });
        lines.extend(tool.map(|read| {
            format!(
                "{} {}: {}",
                read.kind.as_str(),
                read.name,
                read.verdict.human()
            )
        }));
        lines.join("\n")
    }
}
