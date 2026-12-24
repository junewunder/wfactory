use std::collections::{BTreeSet, HashMap};
use std::fmt::Display;

use rusqlite::{Connection, params};
use tracker::{LANDING_PUSH_STEP, PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP, UnitId};

use crate::landed_change::{Commit, Landings};
use crate::pull_request::PULL_REQUEST_PUSH_STEP;
use crate::undo::NotUndone;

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
    Merge,
    HandedOffOnAnOlderBase,
    NotBroughtByItsLanding,
    DidNotLandWhole,
    LostFromTheCheckout,
    OutOfLine,
    BelowPullRequest(u64),
}

impl Display for WhyNotSure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let units = |ids: &BTreeSet<UnitId>| {
            let named: Vec<String> = ids.iter().map(|id| format!("unit {id}")).collect();
            named.join(", ")
        };
        match self {
            WhyNotSure::NobodyRecordedIt => write!(f, "no unit recorded it"),
            WhyNotSure::AnotherUnitRecordedIt(others) => {
                write!(f, "{} recorded it, or a commit it copies", units(others))
            }
            WhyNotSure::HoldsWorkOf(others) => write!(
                f,
                "{} recorded it, and this unit's branch was built on it, so what landed may hold it",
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
        }
    }
}

#[derive(Debug)]
enum Recorded {
    AsItsOwn,
    HandedOffOn(String),
}

#[derive(Debug)]
pub(crate) struct Records {
    of: UnitId,
    own: HashMap<String, Vec<Recorded>>,
    own_authorship: HashMap<String, String>,
    others: HashMap<String, BTreeSet<UnitId>>,
    others_by_authorship: HashMap<String, BTreeSet<UnitId>>,
}

impl Records {
    pub(crate) fn read(landings: &Landings<'_>, unit: UnitId) -> Result<Records, NotUndone> {
        let mut records = Records {
            of: unit,
            own: HashMap::new(),
            own_authorship: HashMap::new(),
            others: HashMap::new(),
            others_by_authorship: HashMap::new(),
        };
        for (by, commit, recorded) in recorded(landings.conn)? {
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
                let known = records.others_by_authorship.entry(commit.authored);
                known.or_default().extend(by);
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
        let Some(recorded) = self.own.get(&commit.id) else {
            return Some(WhyNotSure::NobodyRecordedIt);
        };
        let its_own = recorded.iter().any(|recorded| match recorded {
            Recorded::AsItsOwn => true,
            Recorded::HandedOffOn(base) => commit.parents.first() == Some(base),
        });
        (!its_own).then_some(WhyNotSure::HandedOffOnAnOlderBase)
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

fn recorded(conn: &Connection) -> Result<Vec<(UnitId, String, Recorded)>, NotUndone> {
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
