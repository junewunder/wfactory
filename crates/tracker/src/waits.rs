use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Display;
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, OptionalExtension, named_params, params};
use serde::{Deserialize, Serialize};

use crate::end_value::{HandedValue, handed_value};
use crate::landings::LANDED;
use crate::needs::{
    IN_FLIGHT, NEEDS_MET, OPEN_TO_LANES, TAKES_ITS_DEFAULT, WAITING_ON_BROKEN_BASE,
};
use crate::probes::{MovedBy, ONLY_THE_OWNER_MEETS, moved_by};
use crate::questions::load_question;
use crate::run_move::held_for_a_move;
use crate::wait_input::{WaitRow, open_waits, read_wait_input};
use crate::wishes::kept_for;
use crate::{
    Claim, Error, Hold, Keeps, On, Probed, QUEUE_ORDER, QuestionOption, QuestionRef, Resolution,
    TAKEN, Tracker, UnitId, Wait, apply, label_params, lease_until, load, open_run_in,
};

pub const WAIT_STEP: &str = "wait";

pub const UNREAD_WAIT: &str = "its wait was begun by another wf build in a shape this build does not read, so it resumes here and replay hands the attempt back";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitInput {
    pub on: Vec<On>,
    pub wake_on_stalled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub give_up_after: Option<SignedDuration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StalledIn {
    Stuck,
    Parked,
}

impl Display for StalledIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StalledIn::Stuck => write!(f, "stuck"),
            StalledIn::Parked => write!(f, "parked"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stands", rename_all = "snake_case")]
pub enum Stands {
    Done {
        note: String,
        landed: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<HandedValue>,
    },
    Dropped {
        note: String,
    },
    Answered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        github: Option<crate::GithubReply>,
        option: Option<QuestionOption>,
        note: String,
    },
    Withdrawn {
        note: String,
    },
    Defaulted {
        option: Option<QuestionOption>,
        note: String,
    },
    JobEnded {
        ending: jobs::Ending,
        output: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        past_its_limit: Option<SignedDuration>,
        #[serde(default)]
        ms: i64,
    },
    ProbeMet {
        detail: String,
    },
    TimeCame,
    Stalled {
        state: StalledIn,
        note: String,
    },
    Going {
        now: String,
    },
    GoesOnWithoutTheOwner {
        now: String,
    },
    NeedsAPerson {
        now: String,
    },
    WaitsFor {
        now: String,
        people: Vec<String>,
        you: bool,
        since: Timestamp,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        requested_since: BTreeMap<String, Timestamp>,
    },
    TakesDefaultLater {
        when: String,
    },
}

impl Stands {
    pub fn ended(&self) -> bool {
        !matches!(
            self,
            Stands::Stalled { .. }
                | Stands::Going { .. }
                | Stands::GoesOnWithoutTheOwner { .. }
                | Stands::NeedsAPerson { .. }
                | Stands::WaitsFor { .. }
                | Stands::TakesDefaultLater { .. }
        )
    }

    pub fn stalled(&self) -> bool {
        matches!(self, Stands::Stalled { .. })
    }
}

impl Display for Stands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let said = |note: &str| {
            if note.is_empty() {
                String::new()
            } else {
                format!(": {note}")
            }
        };
        match self {
            Stands::Done {
                note,
                landed: Some(commit),
                ..
            } => write!(f, "done, landed {commit}{}", said(note)),
            Stands::Done {
                note, landed: None, ..
            } => write!(f, "done{}", said(note)),
            Stands::Dropped { note } => write!(f, "dropped{}", said(note)),
            Stands::Answered {
                option: Some(option),
                note,
                ..
            } => write!(
                f,
                "answered {} ({:?}){}",
                option.key,
                option.label,
                said(note)
            ),
            Stands::Answered {
                option: None, note, ..
            } => write!(f, "answered{}", said(note)),
            Stands::Withdrawn { note } => write!(f, "withdrawn{}", said(note)),
            Stands::Defaulted {
                option: Some(option),
                note,
            } => write!(
                f,
                "defaulted to {} ({:?}){}",
                option.key,
                option.label,
                said(note)
            ),
            Stands::Defaulted { option: None, note } => {
                write!(f, "took its default{}", said(note))
            }
            Stands::JobEnded {
                past_its_limit: Some(limit),
                output,
                ending,
                ..
            } if !matches!(ending.ended, jobs::Ended::Exited { .. }) => write!(
                f,
                "ran past its limit of {limit:#}, output in {}",
                output.display()
            ),
            Stands::JobEnded { ending, output, .. } => {
                write!(f, "ended, {}, output in {}", ending.ended, output.display())
            }
            Stands::ProbeMet { detail } => write!(f, "met{}", said(detail)),
            Stands::TimeCame => write!(f, "its time came"),
            Stands::Stalled { state, note } => write!(f, "{state}{}", said(note)),
            Stands::Going { now }
            | Stands::GoesOnWithoutTheOwner { now }
            | Stands::WaitsFor { now, .. }
            | Stands::NeedsAPerson { now } => {
                write!(f, "still going ({now})")
            }
            Stands::TakesDefaultLater { when } => write!(f, "open, {when}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standing {
    pub on: On,
    pub title: String,
    #[serde(flatten)]
    pub stands: Stands,
}

impl Standing {
    pub fn unconfirmed_pull_request(&self) -> bool {
        matches!(&self.on, On::Probe { name, .. } if name == crate::OWNER_PR_PROBE)
            && matches!(self.stands, Stands::Going { .. })
    }

    pub fn waits_on_a_person(&self) -> bool {
        matches!(self.stands, Stands::WaitsFor { .. }) || self.waits_on_the_operator()
    }

    #[deprecated(note = "use waits_on_the_operator")]
    pub fn waits_on_the_owner(&self) -> bool {
        self.waits_on_the_operator()
    }

    pub fn waits_on_the_operator(&self) -> bool {
        match self.stands {
            Stands::WaitsFor { you, .. } => you,
            Stands::NeedsAPerson { .. } => true,
            Stands::Going { .. } => {
                self.on.waits_on_the_operator() && !self.unconfirmed_pull_request()
            }
            _ => false,
        }
    }

    #[deprecated(note = "use for_the_operator")]
    pub fn for_the_owner(&self) -> String {
        self.for_the_operator()
    }

    pub fn for_the_operator(&self) -> String {
        match &self.stands {
            Stands::Stalled { state, note } if note.is_empty() => {
                format!("{} {:?} is {state}", self.on, self.title)
            }
            Stands::Stalled { state, note } => {
                format!("{} {:?} is {state}: {note}", self.on, self.title)
            }
            Stands::Going { .. } if matches!(self.on, On::Question(_)) => format!(
                "{} {:?} is open: answer or withdraw it",
                self.on, self.title
            ),
            Stands::TakesDefaultLater { when } => format!(
                "{} {:?} is open, {when}: answer or withdraw it",
                self.on, self.title
            ),
            Stands::WaitsFor {
                now, you, people, ..
            } => {
                let who = if *you { "you" } else { "others" };
                format!("{} waits on {who} ({}): {now}", self.on, people.join(", "))
            }
            Stands::NeedsAPerson { now } if matches!(&self.on, On::Probe { name, .. } if name == crate::OWNER_PR_PROBE) =>
            {
                format!("{} waits on someone who may merge ({now})", self.on)
            }
            Stands::Going { now } if self.waits_on_the_operator() => {
                format!("{} waits on the operator ({now})", self.on)
            }
            Stands::NeedsAPerson { now } => {
                format!("{} waits until a person acts ({now})", self.on)
            }
            _ => self.to_string(),
        }
    }
}

impl Display for Standing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {:?}: {}", self.on, self.title, self.stands)?;
        if self.unconfirmed_pull_request() {
            write!(f, ", who can move it is not yet known")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Woke {
    pub things: Vec<Standing>,
    pub gave_up: bool,
}

impl Woke {
    pub fn of(&self, on: &On) -> Option<&Stands> {
        self.things
            .iter()
            .find(|thing| &thing.on == on)
            .map(|thing| &thing.stands)
    }

    pub fn ended(&self) -> impl Iterator<Item = &Standing> {
        self.things.iter().filter(|thing| thing.stands.ended())
    }

    pub fn going(&self) -> impl Iterator<Item = &Standing> {
        self.things.iter().filter(|thing| !thing.stands.ended())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub unit: UnitId,
    pub attempt: u32,
    pub effect: i64,
    pub since: Timestamp,
    pub wake_on_stalled: bool,
    pub give_up_at: Option<Timestamp>,
    pub things: Vec<Standing>,
    pub over: bool,
    pub gave_up: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread_from_another_build: bool,
}

impl Waiting {
    pub fn woke(&self) -> Woke {
        Woke {
            things: self.things.clone(),
            gave_up: self.gave_up,
        }
    }

    fn waits_on_people(&self) -> Option<Vec<&Standing>> {
        if self.over || self.give_up_at.is_some() {
            return None;
        }
        let left: Vec<&Standing> = self
            .things
            .iter()
            .filter(|thing| !thing.stands.ended())
            .collect();
        left.iter()
            .all(|thing| thing.stands.stalled() || thing.waits_on_a_person())
            .then_some(left)
    }

    #[deprecated(note = "use only_the_operator_moves")]
    pub fn only_the_owner_moves(&self) -> Option<Vec<&Standing>> {
        self.only_the_operator_moves()
    }

    pub fn only_the_operator_moves(&self) -> Option<Vec<&Standing>> {
        let mut left = self.waits_on_people()?;
        left.retain(|thing| thing.stands.stalled() || thing.waits_on_the_operator());
        (!left.is_empty()).then_some(left)
    }

    pub fn waits_on_others(&self) -> bool {
        self.waits_on_people().is_some_and(|left| {
            left.iter()
                .any(|thing| matches!(thing.stands, Stands::WaitsFor { you: false, .. }))
        })
    }

    pub fn people(&self) -> Vec<String> {
        let mut names = Vec::new();
        for thing in &self.things {
            if let Stands::WaitsFor { people, .. } = &thing.stands {
                for name in people {
                    if !names.contains(name) {
                        names.push(name.clone());
                    }
                }
            }
        }
        names
    }

    pub fn people_since(&self) -> Timestamp {
        self.things
            .iter()
            .filter_map(|thing| match &thing.stands {
                Stands::WaitsFor {
                    since,
                    requested_since,
                    ..
                } => Some(requested_since.values().copied().min().unwrap_or(*since)),
                _ => None,
            })
            .min()
            .unwrap_or(self.since)
            .max(self.since)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitingSince {
    pub unit: UnitId,
    pub attempt: u32,
    pub since: Timestamp,
}

pub fn waiting_since(conn: &Connection) -> Result<Vec<WaitingSince>, Error> {
    let rows: Vec<(i64, u32, i64)> = conn
        .prepare_cached(
            "SELECT unit.id, unit.attempt, max(effect.started_at) AS since
             FROM unit JOIN effect ON effect.unit = unit.id AND effect.attempt = unit.attempt
             WHERE unit.state = ?1 AND effect.kind = ?2 AND effect.result IS NULL
             GROUP BY unit.id ORDER BY since, unit.id",
        )?
        .query_map(params![State::Waiting.to_string(), WAIT_STEP], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(unit, attempt, started_at)| {
            Ok(WaitingSince {
                unit: UnitId(unit),
                attempt,
                since: Timestamp::from_millisecond(started_at).map_err(|_| Error::Corrupt {
                    id: UnitId(unit),
                    column: "effect.started_at",
                    value: started_at.to_string(),
                })?,
            })
        })
        .collect()
}

pub fn wait_of(conn: &Connection, id: UnitId, now: Timestamp) -> Result<Option<Waiting>, Error> {
    let unit = load(conn, id)?;
    let row: Option<(i64, String, i64, Option<String>)> = conn
        .prepare_cached(
            "SELECT id, input, started_at, build FROM effect
             WHERE unit = ?1 AND attempt = ?2 AND kind = ?3 AND result IS NULL
             ORDER BY seq DESC LIMIT 1",
        )?
        .query_row(params![id.0, unit.attempt, WAIT_STEP], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .optional()?;
    let Some((effect, input, started_at, began_by)) = row else {
        return Ok(None);
    };
    let corrupt = |column: &'static str, value: String| Error::Corrupt { id, column, value };
    let since = Timestamp::from_millisecond(started_at)
        .map_err(|_| corrupt("effect.started_at", started_at.to_string()))?;
    let Some(input) = read_wait_input(conn, id, effect, &input, began_by.as_deref())? else {
        return Ok(Some(Waiting {
            unit: id,
            attempt: unit.attempt,
            effect,
            since,
            wake_on_stalled: false,
            give_up_at: None,
            things: Vec::new(),
            over: true,
            gave_up: false,
            unread_from_another_build: true,
        }));
    };
    let things = input
        .on
        .iter()
        .map(|on| standing(conn, on, now))
        .collect::<Result<Vec<_>, _>>()?;
    let give_up_at = input
        .give_up_after
        .map(|after| {
            since
                .checked_add(after)
                .map_err(|_| corrupt("effect.input", format!("give_up_after {after}")))
        })
        .transpose()?;
    let woken = things
        .iter()
        .any(|thing| thing.stands.ended() || (input.wake_on_stalled && thing.stands.stalled()));
    let timed_out = give_up_at.is_some_and(|at| now >= at);
    Ok(Some(Waiting {
        unit: id,
        attempt: unit.attempt,
        effect,
        since,
        wake_on_stalled: input.wake_on_stalled,
        give_up_at,
        things,
        over: woken || timed_out,
        gave_up: timed_out && !woken,
        unread_from_another_build: false,
    }))
}

pub(crate) fn last_note(conn: &Connection, id: UnitId) -> Result<String, Error> {
    Ok(conn
        .prepare_cached("SELECT note FROM transition WHERE machine = ?1 AND subject = ?2 AND event NOT IN ('note', 'edit') ORDER BY id DESC LIMIT 1")?.query_row(
            params![State::NAME, id.0],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastLanding {
    pub effect: i64,
    pub attempt: u32,
    pub commit: Option<String>,
}

pub fn last_landing(conn: &Connection, id: UnitId) -> Result<Option<LastLanding>, Error> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT id, attempt, json_extract(input, '$.commit') FROM effect
                 WHERE unit = ?1 AND {LANDED} ORDER BY id DESC LIMIT 1"
        ))?
        .query_row(params![id.0], |row| {
            Ok(LastLanding {
                effect: row.get(0)?,
                attempt: row.get(1)?,
                commit: row.get(2)?,
            })
        })
        .optional()?)
}

pub fn landed_commit(conn: &Connection, id: UnitId) -> Result<Option<String>, Error> {
    Ok(last_landing(conn, id)?.and_then(|landing| landing.commit))
}

pub(crate) fn standing(conn: &Connection, on: &On, now: Timestamp) -> Result<Standing, Error> {
    match on {
        On::Unit(id) => {
            let unit = load(conn, *id)?;
            let stands = match unit.state {
                State::Done => Stands::Done {
                    note: last_note(conn, *id)?,
                    landed: landed_commit(conn, *id)?,
                    value: handed_value(conn, *id, &unit.title)?,
                },
                State::Dropped => Stands::Dropped {
                    note: last_note(conn, *id)?,
                },
                State::Stuck => Stands::Stalled {
                    state: StalledIn::Stuck,
                    note: last_note(conn, *id)?,
                },
                State::Parked => Stands::Stalled {
                    state: StalledIn::Parked,
                    note: last_note(conn, *id)?,
                },
                state => Stands::Going {
                    now: state.to_string(),
                },
            };
            Ok(Standing {
                on: on.clone(),
                title: unit.title,
                stands,
            })
        }
        On::Question(reference) => {
            let question = load_question(conn, reference)?;
            let stands = match &question.resolution {
                Some(Resolution::Answered {
                    chosen,
                    note,
                    github,
                    ..
                }) => Stands::Answered {
                    github: github.clone(),
                    option: chosen
                        .as_deref()
                        .and_then(|key| question.option(key))
                        .cloned(),
                    note: note.clone(),
                },
                Some(Resolution::Withdrawn { note, .. }) => {
                    Stands::Withdrawn { note: note.clone() }
                }
                Some(Resolution::Defaulted { chosen, note, .. }) => Stands::Defaulted {
                    option: question.option(chosen).cloned(),
                    note: note.clone(),
                },
                None => match &question.takes_default {
                    Some(later) if open_run_in(conn)?.is_some() => Stands::TakesDefaultLater {
                        when: later.to_string(),
                    },
                    _ if let Some(crate::Recipient { login, you, since }) =
                        crate::asked_of(conn, &question)? =>
                    {
                        Stands::WaitsFor {
                            now: format!("{:?} needs an answer from {login}", question.title),
                            requested_since: BTreeMap::from([(login.clone(), since)]),
                            people: vec![login],
                            you,
                            since,
                        }
                    }
                    _ => Stands::Going {
                        now: String::from("open"),
                    },
                },
            };
            Ok(Standing {
                on: On::Question(QuestionRef::Id(question.id)),
                title: question.title,
                stands,
            })
        }
        On::Job(id) => {
            let job = jobs::load_job(conn, *id)?;
            let stands = if job.state.is_final() {
                Stands::JobEnded {
                    ending: job.ending.clone().unwrap_or_else(|| {
                        jobs::Ending::from(jobs::Ended::Lost {
                            why: String::from("its row holds no ending"),
                        })
                    }),
                    output: job.spec.output.clone(),
                    past_its_limit: jobs::stopped_past_limit(conn, *id)?,
                    ms: job
                        .ran()
                        .map_or(0, |ran| i64::try_from(ran.as_millis()).unwrap_or(i64::MAX)),
                }
            } else {
                Stands::Going {
                    now: job.state.to_string(),
                }
            };
            Ok(Standing {
                on: on.clone(),
                title: job.tag.clone().unwrap_or_else(|| job.name.to_string()),
                stands,
            })
        }
        On::Probe { name, arg } => {
            let stands = match crate::probes::probed(conn, name, arg)? {
                Probed::Met { detail, .. } => Stands::ProbeMet { detail },
                going => {
                    let (by, answered) = moved_by(conn, name, arg)?;
                    let now = match (&going, answered) {
                        (Probed::CouldNotTell { .. }, Some(at)) => {
                            let age = now.duration_since(at).max(SignedDuration::ZERO);
                            format!("{going}; last successful check {age:#} ago")
                        }
                        _ => going.to_string(),
                    };
                    match by {
                        MovedBy::People {
                            people,
                            you,
                            since,
                            requested_since,
                        } => Stands::WaitsFor {
                            requested_since,
                            now,
                            people,
                            you,
                            since,
                        },
                        MovedBy::APerson => Stands::NeedsAPerson { now },
                        MovedBy::Itself if on.waits_on_the_operator() => {
                            Stands::GoesOnWithoutTheOwner { now }
                        }
                        MovedBy::Itself | MovedBy::NotSaid => Stands::Going { now },
                    }
                }
            };
            Ok(Standing {
                on: on.clone(),
                title: name.clone(),
                stands,
            })
        }
        On::Time(at) => Ok(Standing {
            on: on.clone(),
            title: String::from("the clock"),
            stands: if now >= *at {
                Stands::TimeCame
            } else {
                Stands::Going {
                    now: format!("until {at}"),
                }
            },
        }),
    }
}

pub fn resolve_wait(conn: &Connection, on: &[On]) -> Result<Vec<On>, Error> {
    let mut resolved = BTreeSet::new();
    for thing in on {
        let thing = match thing {
            On::Unit(id) => {
                load(conn, *id)?;
                On::Unit(*id)
            }
            On::Question(reference) => {
                On::Question(QuestionRef::Id(load_question(conn, reference)?.id))
            }
            On::Job(id) => {
                jobs::load_job(conn, *id)?;
                On::Job(*id)
            }
            On::Probe { .. } | On::Time(_) => thing.clone(),
        };
        resolved.insert(thing);
    }
    Ok(resolved.into_iter().collect())
}

fn waits_of_units(conn: &Connection) -> Result<BTreeMap<UnitId, Vec<UnitId>>, Error> {
    let mut waits: BTreeMap<UnitId, Vec<UnitId>> = BTreeMap::new();
    for WaitRow { unit: id, input } in open_waits(conn, "'claimed', 'waiting'")? {
        waits
            .entry(id)
            .or_default()
            .extend(input.on.iter().filter_map(|on| match on {
                On::Unit(on) => Some(*on),
                On::Question(_) | On::Job(_) | On::Probe { .. } | On::Time(_) => None,
            }));
    }
    Ok(waits)
}

pub fn jobs_waited_for(conn: &Connection) -> Result<BTreeSet<jobs::JobId>, Error> {
    Ok(open_waits(conn, "'claimed', 'waiting'")?
        .into_iter()
        .flat_map(|WaitRow { input, .. }| input.on)
        .filter_map(|on| match on {
            On::Job(id) => Some(id),
            On::Unit(_) | On::Question(_) | On::Probe { .. } | On::Time(_) => None,
        })
        .collect())
}

fn needs_on_units(conn: &Connection) -> Result<BTreeMap<UnitId, Vec<UnitId>>, Error> {
    let mut needs: BTreeMap<UnitId, Vec<UnitId>> = BTreeMap::new();
    let rows: Vec<(i64, i64)> = conn
        .prepare_cached("SELECT unit, on_unit FROM need WHERE on_unit IS NOT NULL")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (unit, on) in rows {
        needs.entry(UnitId(unit)).or_default().push(UnitId(on));
    }
    Ok(needs)
}

pub(crate) fn awaited_by_work_in_flight(conn: &Connection) -> Result<BTreeSet<UnitId>, Error> {
    let mut left: Vec<UnitId> = waits_of_units(conn)?.into_values().flatten().collect();
    let needs = needs_on_units(conn)?;
    let mut awaited = BTreeSet::new();
    while let Some(unit) = left.pop() {
        if awaited.insert(unit) {
            left.extend(needs.get(&unit).into_iter().flatten());
        }
    }
    Ok(awaited)
}

pub(crate) fn path_between(
    conn: &Connection,
    from: UnitId,
    to: UnitId,
) -> Result<Option<Vec<UnitId>>, Error> {
    let mut edges: BTreeMap<UnitId, Vec<UnitId>> = waits_of_units(conn)?;
    for (unit, on) in needs_on_units(conn)? {
        edges.entry(unit).or_default().extend(on);
    }
    let filed: Vec<(i64, i64)> = conn
        .prepare_cached("SELECT parent, unit FROM child")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (parent, child) in filed {
        edges.entry(UnitId(parent)).or_default().push(UnitId(child));
    }
    let mut came_from: BTreeMap<UnitId, UnitId> = BTreeMap::new();
    let mut seen = BTreeSet::from([from]);
    let mut queue = VecDeque::from([from]);
    while let Some(at) = queue.pop_front() {
        if at == to {
            let mut path = vec![to];
            let mut step = to;
            while let Some(previous) = came_from.get(&step) {
                path.push(*previous);
                step = *previous;
            }
            path.reverse();
            return Ok(Some(path));
        }
        for next in edges.get(&at).into_iter().flatten() {
            if seen.insert(*next) {
                came_from.insert(*next, at);
                queue.push_back(*next);
            }
        }
    }
    Ok(None)
}

pub fn refuse_wait_cycle(conn: &Connection, id: UnitId, on: &[On]) -> Result<(), Error> {
    for thing in on {
        let On::Unit(waited) = thing else {
            continue;
        };
        if *waited == id {
            return Err(Error::WaitsOnItself {
                id,
                title: load(conn, id)?.title,
            });
        }
        if let Some(path) = path_between(conn, *waited, id)? {
            return Err(Error::WaitCycle {
                id,
                title: load(conn, id)?.title,
                on: *waited,
                circle: named_path(conn, &path)?,
            });
        }
    }
    Ok(())
}

pub(crate) fn named_path(conn: &Connection, path: &[UnitId]) -> Result<String, Error> {
    Ok(path
        .iter()
        .map(|id| Ok(format!("unit {id} {:?}", load(conn, *id)?.title)))
        .collect::<Result<Vec<_>, Error>>()?
        .join(" -> "))
}

pub(crate) fn moving_without_the_owner(
    conn: &Connection,
    now: Timestamp,
) -> Result<BTreeSet<UnitId>, Error> {
    moving_leaving_out(conn, now, &BTreeSet::new())
}

pub(crate) fn moving_leaving_out(
    conn: &Connection,
    now: Timestamp,
    left_out: &BTreeSet<UnitId>,
) -> Result<BTreeSet<UnitId>, Error> {
    let ids = |sql: &str, at: Option<i64>| -> Result<Vec<UnitId>, Error> {
        let mut statement = conn.prepare_cached(sql)?;
        let read = |row: &rusqlite::Row<'_>| row.get(0).map(UnitId);
        Ok(match at {
            Some(at) => statement
                .query_map(named_params! {":now": at}, read)?
                .collect::<Result<_, _>>()?,
            None => statement.query_map([], read)?.collect::<Result<_, _>>()?,
        })
    };
    let at = now.as_millisecond();
    let mut moving: BTreeSet<UnitId> = ids(
        &format!(
            "SELECT id FROM unit WHERE (({NEEDS_MET}) OR {IN_FLIGHT}) AND NOT {WAITING_ON_BROKEN_BASE}
             UNION SELECT id FROM unit WHERE state = 'queued' AND {OPEN_TO_LANES} AND id IN (SELECT unit FROM need WHERE after > :now
                 OR on_probe IN (SELECT id FROM probe WHERE met_at IS NULL AND NOT {ONLY_THE_OWNER_MEETS})
                 OR on_question IN ({TAKES_ITS_DEFAULT}))
               AND id NOT IN (SELECT unit FROM unmet_need WHERE on_unit IS NOT NULL
                 OR (on_question IS NOT NULL AND on_question NOT IN ({TAKES_ITS_DEFAULT}))
                 OR on_probe IN (SELECT id FROM probe WHERE {ONLY_THE_OWNER_MEETS}))"
        ),
        Some(at),
    )?
    .into_iter()
    .filter(|id| !left_out.contains(id))
    .collect();
    let mut waits = Vec::new();
    for id in ids(
        "SELECT id FROM unit WHERE state = 'waiting' ORDER BY id",
        None,
    )?
    .into_iter()
    .filter(|id| !left_out.contains(id))
    {
        match wait_of(conn, id, now)? {
            Some(waiting) if waiting.over && kept_for(conn, id)?.is_some() => {}
            Some(waiting) => waits.push(waiting),
            None => {
                moving.insert(id);
            }
        }
    }
    loop {
        let mut grew = false;
        for waiting in &waits {
            if moving.contains(&waiting.unit) {
                continue;
            }
            let moves = waiting.over
                || waiting.give_up_at.is_some()
                || waiting
                    .things
                    .iter()
                    .any(|thing| match (&thing.on, &thing.stands) {
                        _ if thing.waits_on_a_person() || thing.unconfirmed_pull_request() => false,
                        (On::Job(_) | On::Probe { .. } | On::Time(_), Stands::Going { .. }) => true,
                        (On::Unit(id), Stands::Going { .. }) => moving.contains(id),
                        (
                            _,
                            Stands::TakesDefaultLater { .. } | Stands::GoesOnWithoutTheOwner { .. },
                        ) => true,
                        _ => false,
                    });
            if moves {
                moving.insert(waiting.unit);
                grew = true;
            }
        }
        if !grew {
            return Ok(moving);
        }
    }
}

pub(crate) fn waiting_taken(
    conn: &Connection,
    only: &str,
    not: &str,
    now: Timestamp,
) -> Result<Vec<Waiting>, Error> {
    let ids: Vec<i64> = conn
        .prepare_cached(&format!(
            "SELECT id FROM unit WHERE state = 'waiting' AND {TAKEN} AND {OPEN_TO_LANES} ORDER BY {QUEUE_ORDER}"
        ))?
        .query_map(named_params! {":only": only, ":not": not}, |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    waits_of_each(conn, ids, now)
}

fn waits_of_each(conn: &Connection, ids: Vec<i64>, now: Timestamp) -> Result<Vec<Waiting>, Error> {
    let mut found = Vec::new();
    for id in ids {
        if let Some(waiting) = wait_of(conn, UnitId(id), now)? {
            found.push(waiting);
        }
    }
    Ok(found)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "resume", rename_all = "snake_case")]
pub enum Resume {
    Resumed(Box<Claim>),
    ReadyUnderOtherLabels { ready: u32 },
    NoneReady,
    RunMoves { to: os::Build },
}

impl Tracker<'_> {
    pub fn suspend(
        &mut self,
        id: UnitId,
        attempt: u32,
        note: &str,
        now: Timestamp,
    ) -> Result<crate::Unit, Error> {
        let mut change = self.begin()?;
        let (unit, holder) = crate::fenced_and_wanted(change.sql(), id, attempt)?;
        let unit = apply(
            &mut change,
            unit.id,
            Event::Suspend,
            &holder,
            note,
            now,
            Keeps::Nothing,
        )?;
        change.commit()?;
        Ok(unit)
    }

    pub fn resume(
        &mut self,
        holder: &str,
        ttl: SignedDuration,
        now: Timestamp,
    ) -> Result<Resume, Error> {
        let until = lease_until(now, ttl)?;
        let (only, not) = label_params(&self.labels);
        let works_on = self.works_on.clone();
        let mut change = self.begin()?;
        if let Some(Wait::RunMoves { to }) = held_for_a_move(change.sql(), works_on.as_ref())? {
            return Ok(Resume::RunMoves { to });
        }
        let ready = waiting_taken(change.sql(), &only, &not, now)?
            .into_iter()
            .find(|waiting| waiting.over);
        let outcome = match ready {
            Some(waiting) => {
                let hold = Hold {
                    holder: holder.to_owned(),
                    until,
                };
                let note = waiting
                    .things
                    .iter()
                    .filter(|thing| {
                        thing.stands.ended() || (waiting.wake_on_stalled && thing.stands.stalled())
                    })
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ");
                let note = if waiting.unread_from_another_build {
                    String::from(UNREAD_WAIT)
                } else if waiting.gave_up {
                    String::from("gave up waiting")
                } else {
                    note
                };
                let unit = apply(
                    &mut change,
                    waiting.unit,
                    Event::Resume,
                    holder,
                    &note,
                    now,
                    Keeps::Lease(hold),
                )?;
                Resume::Resumed(Box::new(Claim {
                    attempt: unit.attempt,
                    unit,
                }))
            }
            None => {
                let ready_elsewhere = waiting_taken(change.sql(), "[]", "[]", now)?
                    .into_iter()
                    .filter(|waiting| waiting.over)
                    .count();
                match u32::try_from(ready_elsewhere).unwrap_or(u32::MAX) {
                    0 => Resume::NoneReady,
                    ready => Resume::ReadyUnderOtherLabels { ready },
                }
            }
        };
        change.commit()?;
        Ok(outcome)
    }

    pub fn wait_of(&self, id: UnitId, now: Timestamp) -> Result<Option<Waiting>, Error> {
        let unit = load(self.store.sql()?, id)?;
        if unit.state != State::Waiting {
            return Ok(None);
        }
        wait_of(self.store.sql()?, id, now)
    }

    pub fn queued_for_work_in_flight(&self, now: Timestamp) -> Result<Vec<UnitId>, Error> {
        let awaited = awaited_by_work_in_flight(self.store.sql()?)?;
        let claimable = self.claimable(now)?;
        Ok(awaited.intersection(&claimable).copied().collect())
    }

    pub fn any_waiting(&self) -> Result<bool, Error> {
        let (only, not) = label_params(&self.labels);
        Ok(self.store.sql()?.query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM unit WHERE state = 'waiting' AND {TAKEN} AND {OPEN_TO_LANES})"),
            named_params! {":only": only, ":not": not},
            |row| row.get(0),
        )?)
    }

    pub fn waits(&self, now: Timestamp) -> Result<Vec<Waiting>, Error> {
        let conn = self.store.sql()?;
        let ids = conn
            .prepare_cached(&format!(
                "SELECT id FROM unit WHERE state = 'waiting' ORDER BY {QUEUE_ORDER}"
            ))?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        waits_of_each(conn, ids, now)
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::{Stands, WaitInput};
    use jobs::JobId;

    use crate::{On, QuestionId, QuestionRef, UnitId};

    const WAIT_INPUT_PINNED: &str = "the wait step's journaled input changed shape, and a waiting unit's row is read by every lane's resume before any replay, so a row this wf build cannot read stops resume for every lane until it is gone: keep old rows readable, with a serde alias for a renamed field and a default for a new one, and leave a new field out at its default with skip_serializing_if";

    #[test]
    fn a_wait_on_one_of_each_thing_is_journaled_as_pinned_and_read_back() {
        let input = WaitInput {
            on: vec![
                On::Unit(UnitId(3)),
                On::Question(QuestionRef::Id(QuestionId(4))),
                On::Job(JobId(5)),
                On::Probe {
                    name: String::from("crate-published"),
                    arg: String::from("foo@2.0"),
                },
                On::Time(Timestamp::from_second(1_800_000_000).unwrap()),
            ],
            wake_on_stalled: false,
            give_up_after: None,
        };
        let pinned = r#"{"on":[{"unit":3},{"question":{"id":4}},{"job":5},{"probe":{"name":"crate-published","arg":"foo@2.0"}},{"time":"2027-01-15T08:00:00Z"}],"wake_on_stalled":false}"#;
        assert_eq!(
            serde_json::to_string(&input).unwrap(),
            pinned,
            "{WAIT_INPUT_PINNED}"
        );
        assert_eq!(
            serde_json::from_str::<WaitInput>(pinned).unwrap(),
            input,
            "{WAIT_INPUT_PINNED}"
        );
    }

    #[test]
    fn a_done_unit_with_no_value_is_journaled_as_before_values() {
        let before = r#"{"stands":"done","note":"looked","landed":null}"#;
        let stands = Stands::Done {
            note: String::from("looked"),
            landed: None,
            value: None,
        };
        assert_eq!(serde_json::to_string(&stands).unwrap(), before);
        assert_eq!(serde_json::from_str::<Stands>(before).unwrap(), stands);
    }
}
