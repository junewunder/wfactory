use std::collections::{BTreeSet, HashMap};
use std::fmt::Display;

use rusqlite::{Connection, params};
use tracker::{LANDING_PUSH_STEP, PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP, UnitId};

use crate::landed_change::{Commit, Landings};
use crate::pull_request::PULL_REQUEST_PUSH_STEP;
use crate::session::SESSION_STEP;
use crate::undo::NotUndone;
use crate::workspace::{REBASE_STEP, TIP_STEP, WORKSPACE_STEP};

const ASKED_AT_ONCE: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotSure {
    pub commit: String,
    pub why: WhyNotSure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhyNotSure {
    NobodyRecordedIt,
    AnotherUnitRecordedIt(BTreeSet<UnitId>),
    HoldsWorkOf(BTreeSet<UnitId>),
    MayHoldWorkOf(BTreeSet<UnitId>),
    OpenWorkWasLost(BTreeSet<UnitId>),
    Merge,
    HandedOffOnAnOlderBase,
    NotBroughtByItsLanding,
    DidNotLandWhole,
    MayHaveLandedBefore,
    LostFromTheCheckout,
    OutOfLine,
    BelowPullRequest(u64),
    BeganOffTheBranch,
    AnotherUnitBeganOnIt(UnitId),
}

impl WhyNotSure {
    pub(crate) fn other_units(&self) -> BTreeSet<UnitId> {
        match self {
            WhyNotSure::AnotherUnitRecordedIt(others)
            | WhyNotSure::HoldsWorkOf(others)
            | WhyNotSure::MayHoldWorkOf(others)
            | WhyNotSure::OpenWorkWasLost(others) => others.clone(),
            WhyNotSure::AnotherUnitBeganOnIt(other) => BTreeSet::from([*other]),
            WhyNotSure::NobodyRecordedIt
            | WhyNotSure::Merge
            | WhyNotSure::HandedOffOnAnOlderBase
            | WhyNotSure::NotBroughtByItsLanding
            | WhyNotSure::DidNotLandWhole
            | WhyNotSure::MayHaveLandedBefore
            | WhyNotSure::LostFromTheCheckout
            | WhyNotSure::OutOfLine
            | WhyNotSure::BelowPullRequest(_)
            | WhyNotSure::BeganOffTheBranch => BTreeSet::new(),
        }
    }
}

impl Display for WhyNotSure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let units = |ids: &BTreeSet<UnitId>| {
            let named: Vec<String> = ids.iter().map(|id| format!("unit {id}")).collect();
            named.join(", ")
        };
        match self {
            WhyNotSure::NobodyRecordedIt => {
                write!(f, "no unit recorded it as landed or handed off")
            }
            WhyNotSure::AnotherUnitRecordedIt(others) => {
                write!(f, "{} recorded it, or a commit it copies", units(others))
            }
            WhyNotSure::HoldsWorkOf(others) => write!(
                f,
                "{} recorded it, and this unit's branch was built on it, so what landed may hold it",
                units(others)
            ),
            WhyNotSure::MayHoldWorkOf(others) => write!(
                f,
                "{} recorded it, and what this unit landed holds some of its change or conflicts with it, so this unit may have taken it in",
                units(others)
            ),
            WhyNotSure::OpenWorkWasLost(others) => write!(
                f,
                "{} recorded it and was open while this unit was worked, and this checkout no longer has it, so wf cannot tell whether what this unit landed holds some of its change",
                units(others)
            ),
            WhyNotSure::Merge => write!(f, "it is a merge commit"),
            WhyNotSure::HandedOffOnAnOlderBase => write!(
                f,
                "this unit handed it off with a base that is not directly below it"
            ),
            WhyNotSure::NotBroughtByItsLanding => write!(
                f,
                "this unit recorded it, or a commit it copies, and something other than its own landing brought it to the branch"
            ),
            WhyNotSure::DidNotLandWhole => write!(
                f,
                "this unit's landing was made from it, but what landed is not its whole change, so something else may have brought the rest to the branch"
            ),
            WhyNotSure::MayHaveLandedBefore => write!(
                f,
                "this unit recorded it, and the branch below what this unit landed already held some of its change or conflicts with it, so something else may have brought that"
            ),
            WhyNotSure::LostFromTheCheckout => write!(
                f,
                "this unit recorded it, and this checkout no longer has it, so wf cannot tell whether something else brought its change to the branch"
            ),
            WhyNotSure::OutOfLine => write!(
                f,
                "it does not sit directly on the commit this unit's landed work continues from"
            ),
            WhyNotSure::BelowPullRequest(number) => write!(
                f,
                "it is directly below what landed by pull request #{number}, and nothing shows that the pull request landed as one commit, so it may have brought this one too"
            ),
            WhyNotSure::BeganOffTheBranch => write!(
                f,
                "this unit began on it when the branch did not hold it, so what landed may hold work that is not this unit's"
            ),
            WhyNotSure::AnotherUnitBeganOnIt(other) => write!(
                f,
                "unit {other} began on it when the branch did not hold it, and it holds work of this unit, so unit {other} may have brought some of that to the branch"
            ),
        }
    }
}

#[derive(Debug)]
pub(crate) enum Recorded {
    AsItsOwn,
    HandedOffOn(String),
    LeftByASession,
}

#[derive(Debug)]
pub(crate) struct Records {
    of: UnitId,
    own: HashMap<String, Vec<Recorded>>,
    own_authorship: HashMap<String, String>,
    others: HashMap<String, BTreeSet<UnitId>>,
    others_by_authorship: HashMap<String, BTreeSet<UnitId>>,
    others_known: Vec<Commit>,
}

impl Records {
    pub(crate) fn read(landings: &Landings<'_>, unit: UnitId) -> Result<Records, NotUndone> {
        let mut records = Records {
            of: unit,
            own: HashMap::new(),
            own_authorship: HashMap::new(),
            others: HashMap::new(),
            others_by_authorship: HashMap::new(),
            others_known: Vec::new(),
        };
        let mut all = recorded(landings.conn)?;
        all.extend(left_by_sessions(landings.conn)?);
        for (by, commit, recorded) in all {
            if by == unit {
                records.own.entry(commit).or_default().push(recorded);
            } else {
                records.others.entry(commit).or_default().insert(by);
            }
        }
        for commit in known(landings, records.own.keys())? {
            if records.own.contains_key(&commit.id) {
                records.own_authorship.insert(commit.id, commit.authored);
            }
        }
        for commit in known(landings, records.others.keys())? {
            if let Some(by) = records.others.get(&commit.id) {
                let authored = commit.authored.clone();
                let known = records.others_by_authorship.entry(authored);
                known.or_default().extend(by);
                records.others_known.push(commit);
            }
        }
        Ok(records)
    }

    pub(crate) fn unit(&self) -> UnitId {
        self.of
    }

    pub(crate) fn own_known(&self) -> Vec<&str> {
        self.own_authorship.keys().map(String::as_str).collect()
    }

    pub(crate) fn lost(&self) -> impl Iterator<Item = &str> {
        let own = self.own.keys().map(String::as_str);
        own.filter(|commit| !self.own_authorship.contains_key(*commit))
    }

    pub(crate) fn is_own(&self, commit: &Commit) -> bool {
        let mut authorship = self.own_authorship.values();
        self.own.contains_key(&commit.id) || authorship.any(|own| *own == commit.authored)
    }

    pub(crate) fn recorded(&self, commit: &str) -> bool {
        self.own.contains_key(commit)
    }

    pub(crate) fn others_known(&self) -> &[Commit] {
        &self.others_known
    }

    pub(crate) fn others_lost(&self) -> BTreeSet<&str> {
        let known = self.others_known.iter().map(|commit| commit.id.as_str());
        let known: BTreeSet<&str> = known.collect();
        let recorded = self.others.keys().map(String::as_str);
        recorded.filter(|commit| !known.contains(commit)).collect()
    }

    pub(crate) fn recorded_by_others(&self, commit: &str) -> BTreeSet<UnitId> {
        self.others.get(commit).cloned().unwrap_or_default()
    }

    pub(crate) fn others(&self, commit: &Commit) -> Option<BTreeSet<UnitId>> {
        let by_id = self.others.get(&commit.id).into_iter();
        let copied = self.others_by_authorship.get(&commit.authored);
        let others: BTreeSet<UnitId> = by_id.chain(copied).flatten().copied().collect();
        (!others.is_empty()).then_some(others)
    }

    pub(crate) fn doubt(&self, commit: &Commit) -> Option<WhyNotSure> {
        if commit.parents.len() > 1 {
            return Some(WhyNotSure::Merge);
        }
        if let Some(others) = self.others(commit) {
            return Some(WhyNotSure::AnotherUnitRecordedIt(others));
        }
        let mut why = Some(WhyNotSure::NobodyRecordedIt);
        for recorded in self.own.get(&commit.id).into_iter().flatten() {
            match recorded {
                Recorded::AsItsOwn => return None,
                Recorded::HandedOffOn(base) if commit.parents.first() == Some(base) => return None,
                Recorded::HandedOffOn(_) => why = Some(WhyNotSure::HandedOffOnAnOlderBase),
                Recorded::LeftByASession => {}
            }
        }
        why
    }
}

fn known<'a>(
    landings: &Landings<'_>,
    recorded: impl Iterator<Item = &'a String>,
) -> Result<Vec<Commit>, NotUndone> {
    let recorded: Vec<&str> = recorded.map(String::as_str).collect();
    let mut known = Vec::new();
    for some in recorded.chunks(ASKED_AT_ONCE) {
        known.extend(landings.log(&[&["--no-walk", "--ignore-missing"], some].concat())?);
    }
    Ok(known)
}

pub(crate) fn recorded(
    conn: &Connection,
) -> Result<Vec<(UnitId, String, Recorded)>, tracker::Error> {
    Ok(conn
        .prepare(
            "SELECT unit, commit_sha AS made, base FROM candidate WHERE base != commit_sha
             UNION SELECT unit, json_extract(input, '$.commit') AS made, NULL FROM effect
                   WHERE kind = ?1 AND made IS NOT NULL AND made IS NOT json_extract(input, '$.onto')
             UNION SELECT unit, json_extract(input, '$.commit') AS made, NULL FROM effect
                   WHERE kind = ?2 AND made IS NOT NULL
             UNION SELECT unit, json_extract(result, '$.head') AS made, NULL FROM effect
                   WHERE kind IN (?3, ?4) AND made IS NOT NULL",
        )?
        .query_map(
            params![
                LANDING_PUSH_STEP,
                PULL_REQUEST_LANDED_STEP,
                PULL_REQUEST_STEP,
                PULL_REQUEST_PUSH_STEP
            ],
            |row| {
                let base: Option<String> = row.get(2)?;
                Ok((
                    UnitId(row.get(0)?),
                    row.get(1)?,
                    base.map_or(Recorded::AsItsOwn, Recorded::HandedOffOn),
                ))
            },
        )?
        .collect::<Result<_, _>>()?)
}

pub(crate) fn left_by_sessions(
    conn: &Connection,
) -> Result<Vec<(UnitId, String, Recorded)>, tracker::Error> {
    let mut landed: HashMap<String, Vec<(i64, UnitId)>> = HashMap::new();
    for step in tracker::landings(conn)? {
        if !step.added_nothing() {
            let by = landed.entry(step.commit).or_default();
            by.push((step.effect, step.unit));
        }
    }
    let left: Vec<(i64, UnitId, String)> = conn
        .prepare(
            "SELECT id, unit, coalesce(json_extract(result, '$.commit'),
                                       json_extract(result, '$.kept')) AS made
             FROM effect AS session
             WHERE kind = ?1 AND made IS NOT NULL AND NOT EXISTS (
               SELECT 1 FROM effect AS earlier
               WHERE earlier.unit = session.unit AND earlier.attempt = session.attempt
                 AND earlier.id < session.id
                 AND ((earlier.kind IN (?2, ?3) AND json_extract(earlier.result, '$.head') = made)
                   OR (earlier.kind = ?4 AND json_extract(earlier.result, '$.onto') = made)))
             ORDER BY id",
        )?
        .query_map(
            params![SESSION_STEP, WORKSPACE_STEP, TIP_STEP, REBASE_STEP],
            |row| Ok((row.get(0)?, UnitId(row.get(1)?), row.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    Ok(left
        .into_iter()
        .filter(|(session, unit, commit)| {
            let mut landings = landed.get(commit).into_iter().flatten();
            !landings.any(|(landing, by)| by != unit && landing < session)
        })
        .map(|(_, unit, commit)| (unit, commit, Recorded::LeftByASession))
        .collect())
}
