use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use store::Store;

use crate::ahead::ahead_of;
use crate::news::REMIND_AFTER;
use crate::wait_input::{WaitRow, open_waits};
use crate::{Error, On, Probed, UnitId};

pub type ProbeFn = fn(&str) -> Result<Option<String>, String>;

pub type ProbeCheck = Arc<dyn Fn(&str) -> Result<Probing, String> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestedAction {
    Review,
    Merge,
    RunChecks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probing {
    Met {
        detail: String,
    },
    NotYet {
        why: String,
    },
    NothingReported {
        why: String,
    },
    GoesOn {
        why: String,
    },
    NeedsAPerson {
        why: String,
    },
    WaitsFor {
        action: RequestedAction,
        why: String,
        people: Vec<String>,
        you: bool,
    },
}

impl From<Option<String>> for Probing {
    fn from(said: Option<String>) -> Probing {
        match said {
            Some(detail) => Probing::Met { detail },
            None => Probing::NotYet { why: String::new() },
        }
    }
}

#[derive(Clone)]
pub struct Probe {
    pub name: String,
    pub every: SignedDuration,
    pub check: ProbeCheck,
}

impl Probe {
    pub fn new<Said: Into<Probing>>(
        name: &str,
        every: SignedDuration,
        check: impl Fn(&str) -> Result<Said, String> + Send + Sync + 'static,
    ) -> Probe {
        Probe {
            name: name.to_owned(),
            every,
            check: Arc::new(move |arg| check(arg).map(Into::into)),
        }
    }
}

impl std::fmt::Debug for Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Probe")
            .field("name", &self.name)
            .field("every", &self.every)
            .finish_non_exhaustive()
    }
}

pub const OWNER_PROBE_PREFIX: &str = "owner-";
pub const OWNER_PR_PROBE: &str = "owner-pr";

pub fn waits_on_the_owner(name: &str) -> bool {
    name.starts_with(OWNER_PROBE_PREFIX)
}

pub(crate) const ONLY_THE_OWNER_MEETS: &str =
    "(needs_a_person IS 1 OR (substr(name, 1, 6) = 'owner-' AND goes_on IS NOT 1))";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProbeRan {
    pub name: String,
    pub arg: String,
    pub probed: Probed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextLook {
    pub name: String,
    pub arg: String,
    pub at: Timestamp,
}

pub fn refuse_unregistered(on: &[On], registered: &[String]) -> Result<(), Error> {
    for thing in on {
        if let On::Probe { name, .. } = thing
            && !registered.contains(name)
        {
            return Err(Error::NoSuchProbe {
                name: name.clone(),
                registered: if registered.is_empty() {
                    String::from("this factory registers none")
                } else {
                    format!("this factory registers {}", registered.join(", "))
                },
            });
        }
    }
    Ok(())
}

pub(crate) struct ProbeColumns {
    name: Option<String>,
    arg: Option<String>,
    checked_at: Option<i64>,
    error: Option<String>,
    met_at: Option<i64>,
    detail: Option<String>,
    why: Option<String>,
}

impl ProbeColumns {
    pub(crate) fn read(row: &Row<'_>, first: usize) -> rusqlite::Result<ProbeColumns> {
        Ok(ProbeColumns {
            name: row.get(first)?,
            arg: row.get(first + 1)?,
            checked_at: row.get(first + 2)?,
            error: row.get(first + 3)?,
            met_at: row.get(first + 4)?,
            detail: row.get(first + 5)?,
            why: row.get(first + 6)?,
        })
    }

    pub(crate) fn into_probed(self) -> Result<(String, String, Probed), Error> {
        let name = self.name.unwrap_or_default();
        let arg = self.arg.unwrap_or_default();
        let time = |column: &'static str, ms: i64| {
            Timestamp::from_millisecond(ms).map_err(|_| Error::CorruptProbe {
                probe: format!("{name}:{arg}"),
                column,
                value: ms.to_string(),
            })
        };
        let why = self.why;
        let probed = match (self.met_at, self.detail, self.checked_at, self.error) {
            (Some(met_at), detail, _, _) => Probed::Met {
                met_at: time("met_at", met_at)?,
                detail: detail.unwrap_or_default(),
            },
            (None, _, Some(checked_at), Some(error)) => Probed::CouldNotTell {
                checked_at: time("checked_at", checked_at)?,
                error,
            },
            (None, _, Some(checked_at), None) => Probed::NotYet {
                checked_at: time("checked_at", checked_at)?,
                why: why.unwrap_or_default(),
            },
            (None, _, None, _) => Probed::NotYetChecked,
        };
        Ok((name, arg, probed))
    }
}

const PROBE_COLUMNS: &str = "name, arg, checked_at, error, met_at, detail, why";

pub(crate) fn probe_row(conn: &Connection, name: &str, arg: &str) -> Result<i64, Error> {
    conn.execute(
        "INSERT INTO probe (name, arg) VALUES (?1, ?2) ON CONFLICT (name, arg) DO NOTHING",
        params![name, arg],
    )?;
    Ok(conn.query_row(
        "SELECT id FROM probe WHERE name = ?1 AND arg = ?2",
        params![name, arg],
        |row| row.get(0),
    )?)
}

pub(crate) fn probed(conn: &Connection, name: &str, arg: &str) -> Result<Probed, Error> {
    let found = conn
        .query_row(
            &format!("SELECT {PROBE_COLUMNS} FROM probe WHERE name = ?1 AND arg = ?2"),
            params![name, arg],
            |row| ProbeColumns::read(row, 0),
        )
        .optional()?;
    match found {
        Some(columns) => Ok(columns.into_probed()?.2),
        None => Ok(Probed::NotYetChecked),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MovedBy {
    NotSaid,
    Itself,
    APerson,
    People {
        people: Vec<String>,
        you: bool,
        since: Timestamp,
        requested_since: BTreeMap<String, Timestamp>,
    },
}

#[derive(Serialize, Deserialize)]
struct RequestedSince {
    action: RequestedAction,
    by_action: BTreeMap<RequestedAction, Requests>,
}

#[derive(Default, Serialize, Deserialize)]
struct Requests {
    by_person: BTreeMap<String, Timestamp>,
    you: Option<Timestamp>,
    others: Option<Timestamp>,
    #[serde(default)]
    others_interrupted: bool,
    #[serde(default)]
    others_told: bool,
}

impl RequestedSince {
    fn kept(conn: &Connection, name: &str, arg: &str) -> Result<Option<Self>, Error> {
        let kept: Option<String> = conn
            .query_row(
                "SELECT requested_since FROM probe WHERE name = ?1 AND arg = ?2",
                params![name, arg],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(kept.as_deref().map(serde_json::from_str).transpose()?)
    }

    fn nobody_is_asked(conn: &Connection, name: &str, arg: &str) -> Result<Option<String>, Error> {
        let Some(mut history) = Self::kept(conn, name, arg)? else {
            return Ok(None);
        };
        for requests in history.by_action.values_mut() {
            requests.others_interrupted = true;
        }
        Ok(Some(serde_json::to_string(&history)?))
    }

    fn update(
        conn: &Connection,
        name: &str,
        arg: &str,
        action: RequestedAction,
        people: &[String],
        you: bool,
        now: Timestamp,
    ) -> Result<String, Error> {
        let mut history = Self::kept(conn, name, arg)?.unwrap_or_else(|| Self {
            action,
            by_action: BTreeMap::new(),
        });
        history.action = action;
        for (asked, requests) in &mut history.by_action {
            if *asked != action {
                requests.others_interrupted = true;
            }
        }
        history
            .by_action
            .entry(action)
            .or_default()
            .update(people, you, now);
        Ok(serde_json::to_string(&history)?)
    }
}

impl Requests {
    fn update(&mut self, people: &[String], you: bool, now: Timestamp) {
        self.by_person = people
            .iter()
            .map(|name| {
                let since = self
                    .by_person
                    .iter()
                    .find(|(old, _)| old.eq_ignore_ascii_case(name))
                    .map_or(now, |(_, since)| *since);
                (name.clone(), since)
            })
            .collect();
        if you {
            self.you.get_or_insert(now);
            self.others_interrupted = true;
            return;
        }
        let stood_all_along = !std::mem::take(&mut self.others_interrupted);
        if self.others_told || (stood_all_along && self.someone_asked_is_due_with_the_others()) {
            return;
        }
        let first = self.by_person.values().copied().min().unwrap_or(now);
        let already_due = now.checked_sub(REMIND_AFTER).unwrap_or(Timestamp::MIN);
        self.others = Some(first.max(already_due));
    }

    fn someone_asked_is_due_with_the_others(&self) -> bool {
        self.others
            .is_some_and(|since| self.by_person.values().any(|asked| *asked <= since))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reminder {
    name: String,
    arg: String,
    action: RequestedAction,
    since: Timestamp,
}

impl Reminder {
    pub(crate) fn now_due(
        conn: &Connection,
        name: &str,
        arg: &str,
    ) -> Result<Option<Reminder>, Error> {
        let Some(history) = RequestedSince::kept(conn, name, arg)? else {
            return Ok(None);
        };
        let asked = history.by_action.get(&history.action);
        Ok(asked.and_then(|asked| asked.others).map(|since| Reminder {
            name: name.to_owned(),
            arg: arg.to_owned(),
            action: history.action,
            since,
        }))
    }

    pub(crate) fn was_told(&self, conn: &Connection) -> Result<bool, Error> {
        let kept = RequestedSince::kept(conn, &self.name, &self.arg)?;
        Ok(kept
            .and_then(|history| {
                history
                    .by_action
                    .get(&self.action)
                    .map(|asked| asked.others_told)
            })
            .unwrap_or(false))
    }

    pub(crate) fn keep_told(&self, conn: &Connection) -> Result<(), Error> {
        let Some(mut history) = RequestedSince::kept(conn, &self.name, &self.arg)? else {
            return Ok(());
        };
        let asked = history.by_action.entry(self.action).or_default();
        if asked.others_told {
            return Ok(());
        }
        asked.others_told = true;
        asked.others = Some(self.since);
        let kept = conn.execute(
            "UPDATE probe SET requested_since = ?3 WHERE name = ?1 AND arg = ?2 AND met_at IS NULL",
            params![self.name, self.arg, serde_json::to_string(&history)?],
        )?;
        if kept > 0 {
            tracing::info!(name: "probe.reminder_told", probe = self.name, arg = self.arg, since = %self.since, "probe.reminder_told");
        }
        Ok(())
    }
}

pub(crate) fn moved_by(
    conn: &Connection,
    name: &str,
    arg: &str,
) -> Result<(MovedBy, Option<Timestamp>), Error> {
    let said = conn
        .query_row(
            "SELECT goes_on, needs_a_person, people, you, requested_since, answered_at FROM probe WHERE name = ?1 AND arg = ?2",
            params![name, arg],
            |row| Ok((row.get::<_, Option<bool>>(0)?, row.get::<_, Option<bool>>(1)?,
                row.get::<_, Option<String>>(2)?, row.get::<_, Option<bool>>(3)?,
                row.get::<_, Option<String>>(4)?, row.get::<_, Option<i64>>(5)?)),
        )
        .optional()?;
    let Some((goes_on, needs_a_person, people, you, since, answered)) = said else {
        return Ok((MovedBy::NotSaid, None));
    };
    let time = |column, at| {
        Timestamp::from_millisecond(at).map_err(|_| Error::CorruptProbe {
            probe: format!("{name}:{arg}"),
            column,
            value: at.to_string(),
        })
    };
    let by = match (people, you, since) {
        (Some(names), Some(you), Some(json)) => {
            let mut history: RequestedSince = serde_json::from_str(&json)?;
            let corrupt = || Error::CorruptProbe {
                probe: format!("{name}:{arg}"),
                column: "requested_since",
                value: json.clone(),
            };
            let asked = history
                .by_action
                .remove(&history.action)
                .ok_or_else(corrupt)?;
            let since = if you { asked.you } else { asked.others }.ok_or_else(corrupt)?;
            MovedBy::People {
                people: serde_json::from_str(&names)?,
                you,
                since,
                requested_since: asked.by_person,
            }
        }
        _ if needs_a_person == Some(true) => MovedBy::APerson,
        _ if goes_on == Some(true) => MovedBy::Itself,
        _ => MovedBy::NotSaid,
    };
    Ok((by, answered.map(|at| time("answered_at", at)).transpose()?))
}

pub(crate) fn was_ever_answered(conn: &Connection, name: &str, arg: &str) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM probe WHERE name = ?1 AND arg = ?2
           AND (met_at IS NOT NULL OR id IN (SELECT probe FROM probe_answer)))",
        params![name, arg],
        |row| row.get(0),
    )?)
}

const NOTHING_REPORTED_SINCE: &str = "
    SELECT min(answer.at) FROM probe JOIN probe_answer AS answer ON answer.probe = probe.id
    WHERE probe.name = ?1 AND probe.arg = ?2 AND answer.nothing_reported = 1
      AND NOT EXISTS (
        SELECT 1 FROM probe_answer AS later
        WHERE later.probe = probe.id AND later.id > answer.id AND later.nothing_reported = 0)";

pub fn nothing_reported_since(
    conn: &Connection,
    name: &str,
    arg: &str,
) -> Result<Option<Timestamp>, Error> {
    let since: Option<i64> =
        conn.query_row(NOTHING_REPORTED_SINCE, params![name, arg], |row| row.get(0))?;
    since
        .map(|at| {
            Timestamp::from_millisecond(at).map_err(|_| Error::CorruptTime {
                table: "probe_answer",
                column: "at",
                value: at,
            })
        })
        .transpose()
}

fn due(probed: &Probed, every: SignedDuration, now: Timestamp) -> bool {
    match probed {
        Probed::Met { .. } => false,
        Probed::NotYetChecked => true,
        Probed::NotYet { checked_at, .. } | Probed::CouldNotTell { checked_at, .. } => {
            ahead_of(*checked_at, now)
                || checked_at
                    .checked_add(every)
                    .is_ok_and(|due_at| due_at <= now)
        }
    }
}

pub const STILL_BEING_ASKED: &str = "it was still being asked when the run that asked it was stopped: a probe answers in seconds, and one that takes longer is asked again only after its interval";

fn last_asked(probed: &Probed) -> Option<Timestamp> {
    match probed {
        Probed::NotYet { checked_at, .. } | Probed::CouldNotTell { checked_at, .. } => {
            Some(*checked_at)
        }
        Probed::Met { met_at, .. } => Some(*met_at),
        Probed::NotYetChecked => None,
    }
}

const LAST_ANSWER: &str = "; the last answer was: ";

fn last_answer(conn: &Connection, name: &str, arg: &str) -> Result<Option<String>, Error> {
    Ok(match probed(conn, name, arg)? {
        Probed::NotYet { why, .. } => Some(why).filter(|why| !why.is_empty()),
        Probed::CouldNotTell { error, .. } => error
            .split_once(LAST_ANSWER)
            .map(|(_, answer)| answer.to_owned()),
        Probed::NotYetChecked | Probed::Met { .. } => None,
    })
}

fn beside_the_last_answer(
    conn: &Connection,
    name: &str,
    arg: &str,
    error: &str,
) -> Result<String, Error> {
    Ok(match last_answer(conn, name, arg)? {
        Some(answer) => format!("{error}{LAST_ANSWER}{answer}"),
        None => error.to_owned(),
    })
}

fn mark_asking(conn: &Connection, name: &str, arg: &str, now: Timestamp) -> Result<(), Error> {
    let error = beside_the_last_answer(conn, name, arg, STILL_BEING_ASKED)?;
    conn.execute(
        "INSERT INTO probe (name, arg, checked_at, error) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (name, arg) DO UPDATE SET checked_at = excluded.checked_at, error = excluded.error, why = NULL
         WHERE probe.met_at IS NULL",
        params![name, arg, now.as_millisecond(), error],
    )?;
    Ok(())
}

const KEEP_AN_ANSWER_THAT_DIFFERS: &str = "
    INSERT INTO probe_answer (probe, at, why, nothing_reported)
    SELECT probe.id, ?3, ?4, ?5 FROM probe
    LEFT JOIN probe_answer AS last
      ON last.id = (SELECT max(id) FROM probe_answer WHERE probe_answer.probe = probe.id)
    WHERE probe.name = ?1 AND probe.arg = ?2 AND (last.id IS NULL OR last.why IS NOT ?4 OR last.nothing_reported != ?5)";

fn record(
    conn: &Connection,
    name: &str,
    arg: &str,
    said: Result<Probing, String>,
    now: Timestamp,
) -> Result<Probed, Error> {
    let at = now.as_millisecond();
    let goes_on = matches!(said, Ok(Probing::GoesOn { .. }));
    let (people, you, requested_since) = match &said {
        Ok(Probing::WaitsFor {
            action,
            people,
            you,
            ..
        }) => (
            Some(serde_json::to_string(people)?),
            Some(*you),
            Some(RequestedSince::update(
                conn, name, arg, *action, people, *you, now,
            )?),
        ),
        Ok(_) => (
            None,
            None,
            RequestedSince::nobody_is_asked(conn, name, arg)?,
        ),
        Err(_) => (None, None, None),
    };
    let needs_a_person = people.is_some() || matches!(said, Ok(Probing::NeedsAPerson { .. }));
    let nothing_reported = matches!(said, Ok(Probing::NothingReported { .. }));
    let (met_at, detail, error, why) = match said {
        Ok(Probing::Met { detail }) => (Some(at), Some(detail), None, None),
        Ok(
            Probing::NotYet { why }
            | Probing::NothingReported { why }
            | Probing::GoesOn { why }
            | Probing::WaitsFor { why, .. }
            | Probing::NeedsAPerson { why },
        ) => (None, None, None, Some(why).filter(|why| !why.is_empty())),
        Err(error) => {
            let error = match error.is_empty() {
                true => "it said nothing",
                false => &error,
            };
            let error = beside_the_last_answer(conn, name, arg, error)?;
            (None, None, Some(error), None)
        }
    };
    let recorded = conn.execute(
        "INSERT INTO probe (name, arg, checked_at, error, met_at, detail, why, goes_on, needs_a_person, people, you, requested_since, answered_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, CASE WHEN ?4 IS NULL THEN ?3 END)
         ON CONFLICT (name, arg) DO UPDATE SET checked_at = excluded.checked_at, error = excluded.error, met_at = excluded.met_at, detail = excluded.detail, why = excluded.why,
           answered_at = coalesce(excluded.answered_at, probe.answered_at),
           requested_since = coalesce(excluded.requested_since, probe.requested_since),
           people = CASE WHEN excluded.error IS NULL THEN excluded.people ELSE probe.people END,
           you = CASE WHEN excluded.error IS NULL THEN excluded.you ELSE probe.you END,
           goes_on = CASE WHEN excluded.error IS NULL THEN excluded.goes_on ELSE probe.goes_on END,
           needs_a_person = CASE WHEN excluded.error IS NULL THEN excluded.needs_a_person ELSE probe.needs_a_person END
         WHERE probe.met_at IS NULL",
        params![name, arg, at, error, met_at, detail, why, goes_on, needs_a_person, people, you, requested_since],
    )?;
    if recorded > 0 && error.is_none() {
        conn.execute(
            KEEP_AN_ANSWER_THAT_DIFFERS,
            params![name, arg, at, why, nothing_reported],
        )?;
    }
    let probed = probed(conn, name, arg)?;
    match &probed {
        Probed::Met { detail, .. } => {
            tracing::info!(name: "probe.met", probe = name, arg, detail, "probe.met");
        }
        Probed::NotYet { why, .. } => {
            tracing::info!(name: "probe.not_yet", probe = name, arg, why, "probe.not_yet");
        }
        Probed::NotYetChecked => {
            tracing::info!(name: "probe.not_yet", probe = name, arg, "probe.not_yet");
        }
        Probed::CouldNotTell { error, .. } => {
            tracing::warn!(name: "probe.could_not_tell", probe = name, arg, error, "probe.could_not_tell");
        }
    }
    Ok(probed)
}

pub struct Probes<'store> {
    store: &'store mut Store,
}

impl<'store> Probes<'store> {
    pub fn new(store: &'store mut Store) -> Probes<'store> {
        Probes { store }
    }

    pub fn wanted(&self) -> Result<Vec<(String, String)>, Error> {
        let conn = self.store.sql()?;
        let mut wanted: BTreeSet<(String, String)> = conn
            .prepare_cached(
                "SELECT DISTINCT probe.name, probe.arg FROM need
                 JOIN probe ON probe.id = need.on_probe JOIN unit ON unit.id = need.unit
                 WHERE probe.met_at IS NULL AND unit.state = 'queued'",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for WaitRow { input, .. } in open_waits(conn, "'waiting'")? {
            for thing in input.on {
                if let On::Probe { name, arg } = thing
                    && !probed(conn, &name, &arg)?.met()
                {
                    wanted.insert((name, arg));
                }
            }
        }
        Ok(wanted.into_iter().collect())
    }

    pub fn next_looks(&self, probes: &[Probe]) -> Result<Vec<NextLook>, Error> {
        let mut next = Vec::new();
        for (name, arg) in self.wanted()? {
            let Some(probe) = probes.iter().find(|probe| probe.name == name) else {
                continue;
            };
            let asked = last_asked(&probed(self.store.sql()?, &name, &arg)?);
            if let Some(at) = asked.and_then(|asked| asked.checked_add(probe.every).ok()) {
                next.push(NextLook { name, arg, at });
            }
        }
        Ok(next)
    }

    pub fn run_due(
        &mut self,
        probes: &[Probe],
        clock: &dyn Fn() -> Timestamp,
    ) -> Result<Vec<ProbeRan>, Error> {
        let mut ran = Vec::new();
        let mut wanted = Vec::new();
        for (name, arg) in self.wanted()? {
            let before = probed(self.store.sql()?, &name, &arg)?;
            let asked = last_asked(&before).filter(|at| !ahead_of(*at, clock()));
            wanted.push((asked, name, arg, before));
        }
        wanted.sort_by(|one, other| (one.0, &one.1, &one.2).cmp(&(other.0, &other.1, &other.2)));
        for (_, name, arg, before) in wanted {
            let registered = probes.iter().find(|probe| probe.name == name);
            let now = clock();
            let said = match registered {
                Some(probe) if due(&before, probe.every, now) => {
                    self.ask(probe, &arg, &before, now)?
                }
                Some(_) => continue,
                None => {
                    let known: Vec<String> =
                        probes.iter().map(|probe| probe.name.clone()).collect();
                    let refused = refuse_unregistered(
                        &[On::Probe {
                            name: name.clone(),
                            arg: arg.clone(),
                        }],
                        &known,
                    )
                    .err()
                    .map(|error| error.to_string())
                    .unwrap_or_default();
                    let recorded =
                        beside_the_last_answer(self.store.sql()?, &name, &arg, &refused)?;
                    if matches!(&before, Probed::CouldNotTell { error, .. } if *error == recorded) {
                        continue;
                    }
                    Err(refused)
                }
            };
            ran.push(self.keep(name, arg, said, clock())?);
        }
        Ok(ran)
    }

    pub fn run_for_the_wait_of(
        &mut self,
        id: UnitId,
        probes: &[Probe],
        no_older_than: SignedDuration,
        clock: &dyn Fn() -> Timestamp,
    ) -> Result<Vec<ProbeRan>, Error> {
        let waits_on: Vec<On> = open_waits(self.store.sql()?, "'waiting'")?
            .into_iter()
            .filter(|row| row.unit == id)
            .flat_map(|WaitRow { input, .. }| input.on)
            .collect();
        let mut ran = Vec::new();
        for thing in waits_on {
            let On::Probe { name, arg } = thing else {
                continue;
            };
            let Some(probe) = probes.iter().find(|probe| probe.name == name) else {
                continue;
            };
            let before = probed(self.store.sql()?, &name, &arg)?;
            let now = clock();
            if due(&before, probe.every.min(no_older_than), now) {
                let said = self.ask(probe, &arg, &before, now)?;
                ran.push(self.keep(name, arg, said, clock())?);
            }
        }
        Ok(ran)
    }

    fn ask(
        &mut self,
        probe: &Probe,
        arg: &str,
        before: &Probed,
        now: Timestamp,
    ) -> Result<Result<Probing, String>, Error> {
        let name = &probe.name;
        let change = self.store.change()?;
        mark_asking(change.sql(), name, arg, now)?;
        change.commit()?;
        if let Some(dated) = last_asked(before).filter(|at| ahead_of(*at, now)) {
            tracing::warn!(
                name: "probe.dated_ahead",
                probe = name,
                arg,
                %dated,
                %now,
                "probe.dated_ahead: the last check was dated ahead of the clock, so the probe counted as due"
            );
        }
        let span = tracing::info_span!("probe", probe = name, arg);
        Ok(span.in_scope(|| {
            catch_unwind(AssertUnwindSafe(|| (probe.check)(arg)))
                .unwrap_or_else(|_| Err(String::from("it panicked")))
        }))
    }

    fn keep(
        &mut self,
        name: String,
        arg: String,
        said: Result<Probing, String>,
        now: Timestamp,
    ) -> Result<ProbeRan, Error> {
        let change = self.store.change()?;
        let probed = record(change.sql(), &name, &arg, said, now)?;
        change.commit()?;
        Ok(ProbeRan { name, arg, probed })
    }
}

#[cfg(test)]
mod tests {
    use super::{ONLY_THE_OWNER_MEETS, OWNER_PROBE_PREFIX};

    #[test]
    fn the_sql_for_an_owner_probe_matches_its_prefix() {
        assert_eq!(
            ONLY_THE_OWNER_MEETS,
            format!(
                "(needs_a_person IS 1 OR (substr(name, 1, {}) = '{OWNER_PROBE_PREFIX}' AND goes_on IS NOT 1))",
                OWNER_PROBE_PREFIX.len()
            )
        );
    }
}
