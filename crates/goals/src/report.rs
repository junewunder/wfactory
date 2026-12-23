use std::collections::BTreeSet;
use std::path::Path;

use cost::Usage;
use experiments::Record;
use rusqlite::Connection;
use serde::{Serialize, Serializer};
use tracker::{Cursor, Question};
use wf::{Timestamp, UnitId, anyhow};

use crate::free_text::{FreeText, Places};
use crate::grouped::{Goal, GoalIssue};
use crate::listing::Listing;
use crate::names::{Name, Names, issue_id};
use crate::owner_needs::{Asking, NeedsTheOwner, with_those_that_filed_it};
use crate::progress::{Fact, Furthest, InTheRun, Landed, Progress, Sources, last_landed};
use crate::records::Records;
use crate::since::{Moved, Unchanged};
use crate::told::{Scope, Told, told_in};
use crate::tried::{Experiments, OnRecord, StillAsked, Tried};
use crate::usage::{self, UsageOfGoals};
use crate::work::opened;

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
    pub experiments_without_a_goal: Experiments,
    pub unchanged: Option<Unchanged>,
    pub cursor: Cursor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoalReport {
    pub what_you_asked_for: Asked,
    pub what_you_can_do_now: Vec<Works>,
    pub how_we_know: Known,
    pub what_remains_uncertain: Uncertain,
    pub decision_needed: Vec<Name>,
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Asked {
    pub goal: Name,
    pub url: String,
    pub reason: Option<FreeText>,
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
    pub to_try: FreeText,
    pub shows: FreeText,
    #[serde(flatten)]
    pub scope: Compared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum Compared {
    AsAsked,
    Narrower { left_out: FreeText },
    Wider { added: FreeText },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Departure {
    pub issue: Name,
    #[serde(flatten)]
    pub scope: Compared,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Known {
    pub issues: Vec<Evidence>,
    pub experiments: Vec<Tried>,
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
    pub experiments: Vec<StillAsked>,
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
    pub why: FreeText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unsure {
    pub about: Name,
    pub what: &'static str,
    pub why: FreeText,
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
        names: &Names<'_>,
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

fn unknowns_of(issue: &Name, progress: &Progress, names: &Names<'_>) -> Vec<Unsure> {
    let run = match &progress.active {
        Some(InTheRun::CannotTell { why }) => Some(why),
        Some(InTheRun::Held | InTheRun::NotHeld) | None => None,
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
        ("whether the run has it", run),
    ]
    .into_iter()
    .filter_map(|(what, why)| {
        Some(Unsure {
            about: issue.clone(),
            what,
            why: names.prose(why?.as_str()),
        })
    })
    .collect()
}

fn evidence_of(issue: &GoalIssue, name: Name, progress: Progress, names: &Names<'_>) -> Evidence {
    let spelled = |why: FreeText| names.prose(why.as_str());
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
                name: names.name(
                    issue.title.as_ref().map(FreeText::as_str),
                    issue_id(merged.number),
                ),
                url: merged.url.clone(),
            }),
        run_has_it: progress.state == Furthest::Active,
    }
}

impl Recorded {
    fn of(told: &Told, names: &Names<'_>, places: &Places) -> Recorded {
        Recorded {
            to_try: FreeText::spaced_as_written(&told.to_try, places),
            shows: names.prose(&told.shows),
            scope: match &told.scope {
                Scope::AsAsked => Compared::AsAsked,
                Scope::Narrower { left_out } => Compared::Narrower {
                    left_out: names.prose(left_out),
                },
                Scope::Wider { added } => Compared::Wider {
                    added: names.prose(added),
                },
            },
        }
    }
}

struct Reading<'a> {
    conn: &'a Connection,
    listing: &'a Listing,
    names: Names<'a>,
    waiting: Waiting,
    usage: UsageOfGoals,
    sources: &'a Sources<'a>,
    places: &'a Places,
    experiments: Result<&'a [Record], &'a str>,
}

impl Reading<'_> {
    fn unknowns_of_goal(&self, goal: &Goal, name: &Name) -> Vec<Unsure> {
        let listed = self
            .listing
            .issues
            .iter()
            .any(|issue| issue.url == goal.url);
        let worked_on = goal.issues.iter().any(|issue| !issue.units.is_empty());
        let usage_unread = self.usage.why_unknown().filter(|_| worked_on);
        let cut = format!("the issue list stopped at {} issues", self.listing.limit);
        [
            (goal.title.is_none(), "what it asks for", TEXT_LEFT_OUT),
            (!listed, "why it was asked", GOAL_NOT_LISTED),
            (
                !self.listing.complete(),
                "whether it has more issues",
                cut.as_str(),
            ),
            (
                self.experiments.is_err(),
                "which experiments it has",
                self.experiments.err().unwrap_or_default(),
            ),
            (
                usage_unread.is_some(),
                "what its sessions used",
                usage_unread.unwrap_or_default(),
            ),
        ]
        .into_iter()
        .filter(|(unknown, _, _)| *unknown)
        .map(|(_, what, why)| Unsure {
            about: name.clone(),
            what,
            why: FreeText::of(why, self.places),
        })
        .collect()
    }

    fn is_about(&self, record: &Record, goal: &Goal) -> bool {
        goal.is_named_by(&record.goal.to_string(), &self.listing.repo)
    }

    fn experiments_where(&self, belongs: impl Fn(&Record) -> bool) -> Experiments {
        let records = self.experiments.unwrap_or_default().iter();
        Experiments::of(records.filter(|record| belongs(record)), &self.names)
    }

    fn recorded_for(&self, issue: &GoalIssue) -> Result<Fact<Recorded>, tracker::Error> {
        let Some((work, _)) = last_landed(&issue.units) else {
            return Ok(Fact::None);
        };
        let Some(landing) = tracker::last_landing(self.conn, work.unit)? else {
            return Ok(Fact::None);
        };
        Ok(match told_in(self.conn, work.unit, landing.attempt) {
            Ok(Some(told)) => Fact::Known(Recorded::of(&told, &self.names, self.places)),
            Ok(None) => Fact::None,
            Err(error) => Fact::Unknown {
                why: self.names.prose(&error.to_string()),
            },
        })
    }

    fn report(&self, goal: &Goal) -> Result<GoalReport, tracker::Error> {
        let names = &self.names;
        let experiments = self.experiments_where(|record| self.is_about(record, goal));
        let name = names.name(goal.title.as_ref().map(FreeText::as_str), goal.reference());
        let units = goal.units();
        let mut report = GoalReport {
            what_you_can_do_now: Vec::new(),
            how_we_know: Known {
                issues: Vec::new(),
                experiments: experiments.how_we_know,
            },
            what_remains_uncertain: Uncertain {
                issues: Vec::new(),
                not_as_asked: Vec::new(),
                experiments: experiments.what_remains_uncertain,
                stuck: of_goal(&self.waiting.stuck, &units),
                unknown: self.unknowns_of_goal(goal, &name),
            },
            decision_needed: of_goal(&self.waiting.questions, &units),
            usage: self.usage.of(goal),
            what_you_asked_for: Asked {
                goal: name,
                url: goal.url.clone(),
                reason: goal
                    .reason
                    .as_ref()
                    .map(|reason| names.prose(reason.as_str())),
            },
        };
        for issue in &goal.issues {
            let name = names.name(
                issue.title.as_ref().map(FreeText::as_str),
                issue_id(issue.number),
            );
            let progress = Progress::of(&issue.url, &issue.units, self.sources, self.places);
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
                            why: why.clone(),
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
                        .issues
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
    places: &Places,
    listing: &Listing,
    sources: &Sources<'_>,
    experiments: Result<&OnRecord, &str>,
    since: Option<Cursor>,
) -> anyhow::Result<Report> {
    let on_record = experiments.map_or(&[][..], |experiments| &experiments.records);
    let store = opened(state_dir)?;
    let cursor = Cursor::now(
        store.sql()?,
        since.unwrap_or(Cursor::START),
        listing.read_at,
    )?;
    let Records {
        store,
        questions,
        names,
        goals,
        ..
    } = Records::read(store, listing, on_record, places)?;
    let conn = store.sql()?;
    let waiting = Waiting::read(conn, &questions, &names)?;
    let usage = UsageOfGoals::read(state_dir, conn, &goals)?;
    let needs_the_owner = Asking {
        conn,
        factory,
        chosen_from: "goals report",
        goals: &goals,
        names: &names,
    }
    .read(&questions)?;
    let reading = Reading {
        conn,
        listing,
        names,
        waiting,
        usage,
        sources,
        places,
        experiments: experiments.map(|_| on_record),
    };
    let told_again = |record: &Record| {
        since.is_none_or(|since| {
            experiments.is_ok_and(|experiments| experiments.changed_after(record, since))
        })
    };
    let experiments_without_a_goal = reading.experiments_where(|record| {
        told_again(record)
            && !goals
                .goals
                .iter()
                .any(|goal| reading.is_about(record, goal))
    });
    let (shown, unchanged) = match since {
        None => (goals.goals, None),
        Some(since) => {
            let moved = Moved::after(since, conn, listing, &questions)?;
            let (shown, still): (Vec<Goal>, Vec<Goal>) =
                goals.goals.into_iter().partition(|goal| {
                    moved.touched(goal)
                        || experiments.is_err()
                        || on_record
                            .iter()
                            .any(|record| reading.is_about(record, goal) && told_again(record))
                });
            let goals = still.len();
            (shown, Some(Unchanged { since, goals }))
        }
    };
    Ok(Report {
        needs_the_owner,
        repo: listing.repo.clone(),
        read_at: listing.read_at,
        goals: shown
            .iter()
            .map(|goal| reading.report(goal))
            .collect::<Result<_, _>>()?,
        experiments_without_a_goal,
        unchanged,
        cursor,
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

impl Known {
    fn lines(&self) -> Vec<String> {
        let issues = self.issues.iter().flat_map(Evidence::lines);
        let experiments = self.experiments.iter().map(Tried::words);
        issues.chain(experiments).collect()
    }
}

impl Departure {
    fn words(&self) -> String {
        let scope = match &self.scope {
            Compared::AsAsked => String::from("as asked"),
            Compared::Narrower { left_out } => {
                format!("narrower than asked. Left out: {}", left_out.brief())
            }
            Compared::Wider { added } => format!("wider than asked. Added: {}", added.brief()),
        };
        format!("- {}: {scope}", self.issue)
    }
}

impl Uncertain {
    fn lines(&self) -> Vec<String> {
        let issues = self.issues.iter().map(NotShown::words);
        let not_as_asked = self.not_as_asked.iter().map(Departure::words);
        let experiments = self.experiments.iter().map(StillAsked::words);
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
            .chain(experiments)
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
        request.extend(asked.reason.iter().map(FreeText::to_string));
        let works = self.what_you_can_do_now.iter().flat_map(Works::lines);
        let decisions = self
            .decision_needed
            .iter()
            .map(|asked| format!("- {asked}"));
        let usage = self.usage.iter().map(usage::words);
        [
            part(ASKED, request, ""),
            part(CAN_DO, works.collect(), "Nothing yet"),
            part(EVIDENCE, self.how_we_know.lines(), "Nothing to show yet"),
            part(UNCERTAIN, self.what_remains_uncertain.lines(), "Nothing"),
            part(DECISIONS, decisions.collect(), "None"),
            usage.flat_map(|line| [String::new(), line]).collect(),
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
        let without_a_goal = self.experiments_without_a_goal.lines_without_a_goal();
        if !without_a_goal.is_empty() {
            lines.extend([String::new(), BETWEEN_GOALS.to_owned(), String::new()]);
            lines.extend(without_a_goal);
        }
        lines.extend([String::new(), BETWEEN_GOALS.to_owned(), String::new()]);
        lines.extend(self.unchanged.iter().flat_map(Unchanged::lines));
        lines.push(format!("cursor: {}", self.cursor));
        lines.join("\n")
    }
}
