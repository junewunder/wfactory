use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::Connection;
use serde::{Serialize, Serializer};
use tracker::Question;
use wf::{Timestamp, Tracker, UnitId, anyhow};

use crate::grouped::{Goal, GoalIssue, Goals};
use crate::listing::Listing;
use crate::names::{Name, Names, Prose, issue_id};
use crate::owner_needs::{Asking, NeedsTheOwner, with_those_that_filed_it};
use crate::progress::{Fact, Furthest, Landed, Progress, Sources, last_landed};
use crate::told::{Scope, Told, told_in};
use crate::work::{Work, opened};

const ASKED: &str = "What you asked for";
const CAN_DO: &str = "What you can do now";
const EVIDENCE: &str = "How we know";
const UNCERTAIN: &str = "What remains uncertain";
const DECISIONS: &str = "Decision needed";
const BETWEEN_GOALS: &str = "--------";
const CLOSED: &str = "closed";
const TEXT_LEFT_OUT: &str = "another account wrote or edited its text, so it is left out";
const GOAL_NOT_LISTED: &str = "it is not in the issue list the last goals refresh kept";
const SHORT_COMMIT: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub needs_the_owner: NeedsTheOwner,
    pub repo: String,
    pub read_at: Timestamp,
    pub goals: Vec<GoalReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoalReport {
    pub what_you_asked_for: Asked,
    pub what_you_can_do_now: Vec<Works>,
    pub how_we_know: Vec<Evidence>,
    pub what_remains_uncertain: Uncertain,
    pub decision_needed: Vec<Name>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Asked {
    pub goal: Name,
    pub url: String,
    pub reason: Option<Prose>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Works {
    pub issue: Name,
    pub state: Furthest,
    #[serde(serialize_with = "known_or_null")]
    pub recorded: Fact<Recorded>,
}

fn known_or_null<T: Serialize, S: Serializer>(
    fact: &Fact<T>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match fact {
        Fact::Known(known) => serializer.serialize_some(known),
        Fact::None | Fact::Unknown { .. } => serializer.serialize_none(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Recorded {
    #[serde(rename = "try")]
    pub to_try: String,
    pub shows: Prose,
    #[serde(flatten)]
    pub scope: Compared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum Compared {
    AsAsked,
    Narrower { left_out: Prose },
    Wider { added: Prose },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Departure {
    pub issue: Name,
    #[serde(flatten)]
    pub scope: Compared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Evidence {
    pub issue: Name,
    pub check: Fact<Passed>,
    pub commit: Fact<Landed>,
    pub pull_request: Option<Merged>,
    pub run_has_it: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Passed {
    pub check: String,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Merged {
    #[serde(flatten)]
    pub name: Name,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Uncertain {
    pub issues: Vec<NotShown>,
    pub not_as_asked: Vec<Departure>,
    pub stuck: Vec<Stuck>,
    pub unknown: Vec<Unsure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotShown {
    pub issue: Name,
    pub state: Furthest,
    pub closed: bool,
    pub landed: Option<Landed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stuck {
    pub unit: Name,
    pub why: Prose,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unsure {
    pub about: Name,
    pub what: &'static str,
    pub why: Prose,
}

struct OfUnits<T> {
    units: Vec<UnitId>,
    entry: T,
}

struct Waiting {
    stuck: Vec<OfUnits<Stuck>>,
    questions: Vec<OfUnits<Name>>,
}

fn of_goal<T: Clone>(entries: &[OfUnits<T>], units: &BTreeSet<UnitId>) -> Vec<T> {
    entries
        .iter()
        .filter(|of| of.units.iter().any(|unit| units.contains(unit)))
        .map(|of| of.entry.clone())
        .collect()
}

impl Waiting {
    fn read(
        conn: &Connection,
        questions: &[Question],
        names: &Names,
    ) -> Result<Waiting, tracker::Error> {
        let stuck = tracker::stuck_units(conn)?
            .into_iter()
            .map(|stuck| {
                Ok(OfUnits {
                    units: with_those_that_filed_it(conn, stuck.unit)?,
                    entry: Stuck {
                        unit: names.unit(stuck.unit, &stuck.title),
                        why: names.prose(&stuck.why),
                    },
                })
            })
            .collect::<Result<_, tracker::Error>>()?;
        let questions = questions
            .iter()
            .filter(|question| question.resolution.is_none())
            .filter_map(|question| Some((question, question.asked_by?.unit)))
            .map(|(question, unit)| {
                Ok(OfUnits {
                    units: with_those_that_filed_it(conn, unit)?,
                    entry: names.question(question),
                })
            })
            .collect::<Result<_, tracker::Error>>()?;
        Ok(Waiting { stuck, questions })
    }
}

fn unknowns_of(issue: &Name, progress: &Progress, names: &Names) -> Vec<Unsure> {
    let run = match &progress.active {
        Some(wf::Holds::CannotTell { why }) => Some(why),
        Some(wf::Holds::Held | wf::Holds::NotHeld) | None => None,
    };
    [
        (
            "whether a check passed on its work",
            progress.demonstrated.why_unknown(),
        ),
        (
            "whether it is on the default branch",
            progress.landed.why_unknown(),
        ),
        ("whether the run has it", run.map(String::as_str)),
    ]
    .into_iter()
    .filter_map(|(what, why)| {
        Some(Unsure {
            about: issue.clone(),
            what,
            why: names.prose(why?),
        })
    })
    .collect()
}

fn evidence_of(issue: &GoalIssue, name: Name, progress: Progress, names: &Names) -> Evidence {
    let spelled = |why: String| names.prose(&why).to_string();
    Evidence {
        issue: name,
        check: progress.demonstrated.map(
            |passed| Passed {
                check: passed.check,
                commit: passed.commit,
            },
            spelled,
        ),
        commit: progress.landed.map(|landed| landed, spelled),
        pull_request: last_landed(&issue.units)
            .and_then(|(unit, _)| unit.pull_request.as_ref())
            .map(|merged| Merged {
                name: names.name(issue.title.as_deref(), issue_id(merged.number)),
                url: merged.url.clone(),
            }),
        run_has_it: progress.state == Furthest::Active,
    }
}

impl Recorded {
    fn of(told: Told, names: &Names) -> Recorded {
        Recorded {
            to_try: told.to_try,
            shows: names.prose(&told.shows),
            scope: match told.scope {
                Scope::AsAsked => Compared::AsAsked,
                Scope::Narrower { left_out } => Compared::Narrower {
                    left_out: names.prose(&left_out),
                },
                Scope::Wider { added } => Compared::Wider {
                    added: names.prose(&added),
                },
            },
        }
    }
}

struct Reading<'a> {
    conn: &'a Connection,
    listing: &'a Listing,
    names: Names,
    waiting: Waiting,
    sources: &'a Sources<'a>,
}

impl Reading<'_> {
    fn unknowns_of_goal(&self, goal: &Goal, name: &Name) -> Vec<Unsure> {
        let listed = self
            .listing
            .issues
            .iter()
            .any(|issue| issue.url == goal.url);
        let cut = format!("the issue list stopped at {} issues", self.listing.limit);
        [
            (goal.title.is_none(), "what it asks for", TEXT_LEFT_OUT),
            (!listed, "why it was asked", GOAL_NOT_LISTED),
            (
                !self.listing.complete(),
                "whether it has more issues",
                cut.as_str(),
            ),
        ]
        .into_iter()
        .filter(|(unknown, _, _)| *unknown)
        .map(|(_, what, why)| Unsure {
            about: name.clone(),
            what,
            why: self.names.prose(why),
        })
        .collect()
    }

    fn recorded_for(&self, issue: &GoalIssue) -> Result<Fact<Recorded>, tracker::Error> {
        let Some((work, _)) = last_landed(&issue.units) else {
            return Ok(Fact::None);
        };
        let Some(landing) = tracker::last_landing(self.conn, work.unit)? else {
            return Ok(Fact::None);
        };
        Ok(match told_in(self.conn, work.unit, landing.attempt) {
            Ok(Some(told)) => Fact::Known(Recorded::of(told, &self.names)),
            Ok(None) => Fact::None,
            Err(error) => Fact::Unknown {
                why: error.to_string(),
            },
        })
    }

    fn report(&self, goal: &Goal) -> Result<GoalReport, tracker::Error> {
        let names = &self.names;
        let name = names.name(goal.title.as_deref(), goal.reference());
        let units: BTreeSet<UnitId> = goal
            .issues
            .iter()
            .flat_map(|issue| &issue.units)
            .map(|work| work.unit)
            .collect();
        let mut report = GoalReport {
            what_you_can_do_now: Vec::new(),
            how_we_know: Vec::new(),
            what_remains_uncertain: Uncertain {
                issues: Vec::new(),
                not_as_asked: Vec::new(),
                stuck: of_goal(&self.waiting.stuck, &units),
                unknown: self.unknowns_of_goal(goal, &name),
            },
            decision_needed: of_goal(&self.waiting.questions, &units),
            what_you_asked_for: Asked {
                goal: name,
                url: goal.url.clone(),
                reason: goal.reason.as_deref().map(|reason| names.prose(reason)),
            },
        };
        for issue in &goal.issues {
            let name = names.name(issue.title.as_deref(), issue_id(issue.number));
            let progress = Progress::of(&issue.url, &issue.units, self.sources);
            let uncertain = &mut report.what_remains_uncertain;
            if issue.title.is_none() && issue.url != goal.url {
                uncertain.unknown.push(Unsure {
                    about: name.clone(),
                    what: "what it asks for",
                    why: names.prose(TEXT_LEFT_OUT),
                });
            }
            uncertain
                .unknown
                .extend(unknowns_of(&name, &progress, names));
            match progress.state {
                Furthest::Landed | Furthest::Active => {
                    let recorded = self.recorded_for(issue)?;
                    match &recorded {
                        Fact::Known(recorded) if recorded.scope != Compared::AsAsked => {
                            uncertain.not_as_asked.push(Departure {
                                issue: name.clone(),
                                scope: recorded.scope.clone(),
                            });
                        }
                        Fact::Unknown { why } => uncertain.unknown.push(Unsure {
                            about: name.clone(),
                            what: "what its session recorded to try",
                            why: names.prose(why),
                        }),
                        Fact::Known(_) | Fact::None => {}
                    }
                    report.what_you_can_do_now.push(Works {
                        issue: name.clone(),
                        state: progress.state,
                        recorded,
                    });
                    report
                        .how_we_know
                        .push(evidence_of(issue, name, progress, names));
                }
                Furthest::Proposed | Furthest::Demonstrated | Furthest::Unknown => {
                    uncertain.issues.push(NotShown {
                        issue: name,
                        state: progress.state,
                        closed: issue.state == CLOSED,
                        landed: match progress.landed {
                            Fact::Known(landed) => Some(landed),
                            Fact::None | Fact::Unknown { .. } => None,
                        },
                    });
                }
            }
        }
        Ok(report)
    }
}

pub fn report(
    state_dir: &Path,
    factory: &str,
    listing: &Listing,
    sources: &Sources<'_>,
) -> anyhow::Result<Report> {
    let mut store = opened(state_dir)?;
    let work = Work::of(&mut store)?;
    let units = Tracker::new(&mut store).list(None)?;
    let questions = Tracker::new(&mut store).questions()?;
    let names = Names::read(listing, &work, &units, &questions)?;
    let goals = Goals::of(listing, &work);
    let conn = store.sql()?;
    let waiting = Waiting::read(conn, &questions, &names)?;
    let needs_the_owner = Asking {
        conn,
        factory,
        goals: &goals,
        names: &names,
    }
    .read(&questions)?;
    let reading = Reading {
        conn,
        listing,
        names,
        waiting,
        sources,
    };
    Ok(Report {
        needs_the_owner,
        repo: listing.repo.clone(),
        read_at: listing.read_at,
        goals: goals
            .goals
            .iter()
            .map(|goal| reading.report(goal))
            .collect::<Result<_, _>>()?,
    })
}

fn short(commit: &str) -> &str {
    commit.get(..SHORT_COMMIT).unwrap_or(commit)
}

fn see_uncertain() -> String {
    format!("cannot tell, see {UNCERTAIN}")
}

impl Works {
    fn lines(&self) -> Vec<String> {
        let state = match self.state {
            Furthest::Active => "active, the run has it",
            _ => "landed, the run does not have it yet",
        };
        let mut lines = vec![format!("- {}: {state}", self.issue)];
        match &self.recorded {
            Fact::Known(recorded) => lines.extend([
                format!("  Try: {}", recorded.to_try),
                format!("  Shows: {}", recorded.shows),
            ]),
            Fact::None => lines.push(String::from("  Try: nothing recorded")),
            Fact::Unknown { .. } => lines.push(format!("  Try: {}", see_uncertain())),
        }
        lines
    }
}

impl Evidence {
    fn lines(&self) -> [String; 5] {
        let check = match &self.check {
            Fact::Known(passed) => format!("{} passed on {}", passed.check, short(&passed.commit)),
            Fact::None => String::from("no pass on record"),
            Fact::Unknown { .. } => see_uncertain(),
        };
        let commit = match &self.commit {
            Fact::Known(landed) => format!("{} on {}", short(&landed.commit), landed.branch),
            Fact::None => String::from("none on record"),
            Fact::Unknown { .. } => see_uncertain(),
        };
        let pull_request = self.pull_request.as_ref().map_or_else(
            || String::from("none on record"),
            |merged| merged.name.to_string(),
        );
        let run = if self.run_has_it { "yes" } else { "not yet" };
        [
            format!("- {}", self.issue),
            format!("  Check: {check}"),
            format!("  Commit: {commit}"),
            format!("  Pull request: {pull_request}"),
            format!("  In the run: {run}"),
        ]
    }
}

impl NotShown {
    fn words(&self) -> String {
        let state = match (self.state, &self.landed) {
            (Furthest::Proposed, _) => String::from("proposed"),
            (Furthest::Demonstrated, _) => String::from("demonstrated, not landed"),
            (_, Some(landed)) => format!(
                "unknown, though {} is on {}",
                short(&landed.commit),
                landed.branch
            ),
            (_, None) => String::from("unknown"),
        };
        let closed = if self.closed {
            ", and closed on GitHub"
        } else {
            ""
        };
        format!("- {}: {state}{closed}", self.issue)
    }
}

impl Departure {
    fn words(&self) -> String {
        let scope = match &self.scope {
            Compared::AsAsked => String::from("as asked"),
            Compared::Narrower { left_out } => {
                format!("narrower than asked. Left out: {left_out}")
            }
            Compared::Wider { added } => format!("wider than asked. Added: {added}"),
        };
        format!("- {}: {scope}", self.issue)
    }
}

impl Uncertain {
    fn lines(&self) -> Vec<String> {
        let issues = self.issues.iter().map(NotShown::words);
        let not_as_asked = self.not_as_asked.iter().map(Departure::words);
        let stuck = self
            .stuck
            .iter()
            .map(|stuck| format!("- {}: stuck. {}", stuck.unit, stuck.why.brief()));
        let unknown = self.unknown.iter().map(|unsure| {
            format!(
                "- {}: cannot tell {}. {}",
                unsure.about,
                unsure.what,
                unsure.why.brief()
            )
        });
        issues
            .chain(not_as_asked)
            .chain(stuck)
            .chain(unknown)
            .collect()
    }
}

fn part(heading: &str, lines: Vec<String>, when_empty: &str) -> Vec<String> {
    let lines = if lines.is_empty() {
        vec![when_empty.to_owned()]
    } else {
        lines
    };
    [String::new(), heading.to_owned()]
        .into_iter()
        .chain(lines)
        .collect()
}

impl GoalReport {
    fn lines(&self) -> Vec<String> {
        let asked = &self.what_you_asked_for;
        let mut request = vec![asked.goal.to_string()];
        request.extend(asked.reason.iter().map(Prose::to_string));
        let works = self.what_you_can_do_now.iter().flat_map(Works::lines);
        let evidence = self.how_we_know.iter().flat_map(Evidence::lines);
        let decisions = self
            .decision_needed
            .iter()
            .map(|asked| format!("- {asked}"));
        [
            part(ASKED, request, ""),
            part(CAN_DO, works.collect(), "Nothing yet"),
            part(EVIDENCE, evidence.collect(), "Nothing to show yet"),
            part(UNCERTAIN, self.what_remains_uncertain.lines(), "Nothing"),
            part(DECISIONS, decisions.collect(), "None"),
        ]
        .concat()
    }
}

impl Report {
    pub fn human(&self) -> String {
        let mut lines = self.needs_the_owner.lines();
        lines.push(String::new());
        lines.push(format!(
            "Goals of {}, by the issue list read at {}",
            self.repo, self.read_at
        ));
        for goal in &self.goals {
            lines.push(String::new());
            lines.push(BETWEEN_GOALS.to_owned());
            lines.extend(goal.lines());
        }
        lines.join("\n")
    }
}
