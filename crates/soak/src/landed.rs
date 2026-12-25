use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, ensure};
use jiff::Timestamp;
use rusqlite::{Connection, Row};
use serde::Deserialize;

use crate::breach::Breach;
use crate::plan::Number;
use crate::rig::said_by;

const MAY_CHANGE: &str = "may change";
const STILL_AT_IT: &[&str] = &[
    "claimed",
    "parking",
    "dropping",
    "requeueing",
    "waiting",
    "ready_to_land",
    "landing",
    "recalling",
];

#[derive(Debug, Clone)]
pub struct Remote {
    origin: PathBuf,
    branch: String,
    seeded: String,
    removed: BTreeMap<Number, String>,
}

impl Remote {
    pub fn just_seeded(origin: &Path) -> anyhow::Result<Remote> {
        let branch = git(origin, &["symbolic-ref", "--short", "HEAD"])?;
        let seeded = tip_of(origin, &branch)?;
        Ok(Remote {
            origin: origin.to_path_buf(),
            branch,
            seeded,
            removed: BTreeMap::new(),
        })
    }

    pub fn take_away(&self) -> anyhow::Result<()> {
        Ok(std::fs::rename(
            &self.origin,
            self.origin.with_extension("away"),
        )?)
    }

    pub fn put_back(&self) -> anyhow::Result<()> {
        Ok(std::fs::rename(
            self.origin.with_extension("away"),
            &self.origin,
        )?)
    }

    pub fn rewind(&mut self, fault: Number) -> anyhow::Result<()> {
        let tip = tip_of(&self.origin, &self.branch)?;
        ensure!(
            tip != self.seeded,
            "nothing has landed yet on {}: the remote is still at the seed {}",
            self.branch,
            tip
        );
        ensure!(
            !self.removed.contains_key(&fault),
            "fault {fault} already rewound the remote"
        );
        let branch = format!("refs/heads/{}", self.branch);
        git(
            &self.origin,
            &["update-ref", &branch, &format!("{tip}^1"), &tip],
        )?;
        self.removed.insert(fault, tip);
        Ok(())
    }

    pub fn removed_by(&self, fault: Number) -> Option<&str> {
        self.removed.get(&fault).map(String::as_str)
    }

    pub(crate) fn was_removed(&self, commit: &str) -> bool {
        self.removed.values().any(|removed| removed == commit)
    }
}

struct Branch<'r> {
    remote: &'r Remote,
    tip: String,
    since_the_seed: Vec<String>,
    all: HashSet<String>,
}

impl Landing<'_> {
    fn breach(&self, title: &'static str, said: String) -> anyhow::Result<Breach> {
        Ok(Breach {
            title,
            said,
            unit: Some(self.unit),
            at: self.at.map(Timestamp::from_millisecond).transpose()?,
        })
    }
}

impl<'r> Branch<'r> {
    fn read(remote: &'r Remote) -> anyhow::Result<Branch<'r>> {
        let tip = tip_of(&remote.origin, &remote.branch)?;
        let since = format!("{}..{tip}", remote.seeded);
        Ok(Branch {
            since_the_seed: commits(&remote.origin, &["--topo-order", "--reverse", &since])?,
            all: commits(&remote.origin, &[&tip])?.into_iter().collect(),
            tip,
            remote,
        })
    }

    fn holds(&self, commit: &str) -> bool {
        self.all.contains(commit)
    }

    fn brought_by(&self, push: &Push) -> anyhow::Result<Vec<String>> {
        if !self.holds(&push.commit) {
            return Ok(Vec::new());
        }
        if !self.holds(&push.onto) {
            return Ok(vec![push.commit.clone()]);
        }
        commits(
            &self.remote.origin,
            &[&format!("{}..{}", push.onto, push.commit)],
        )
    }
}

struct Unit {
    title: String,
    state: String,
    attempt: i64,
}

struct Push {
    unit: i64,
    attempt: i64,
    seq: i64,
    commit: String,
    onto: String,
    ended: bool,
    at: i64,
}

struct Candidate {
    unit: i64,
    attempt: i64,
    landed: Option<String>,
    landing_checks: Vec<String>,
    gate_checks: Vec<String>,
}

struct CheckStep {
    unit: i64,
    attempt: i64,
    seq: i64,
    name: String,
    commit: String,
    verdict: String,
}

struct Rebase {
    unit: i64,
    attempt: i64,
    seq: i64,
}

struct Journal {
    units: BTreeMap<i64, Unit>,
    pushes: Vec<Push>,
    candidates: Vec<Candidate>,
    checks: Vec<CheckStep>,
    rebases: Vec<Rebase>,
}

struct Landing<'j> {
    unit: i64,
    attempt: i64,
    commit: &'j str,
    pushed_at: i64,
    recorded: bool,
    at: Option<i64>,
}

#[derive(Deserialize)]
struct LandingCheck {
    name: Option<String>,
}

#[derive(Deserialize)]
struct GatePassed {
    checks: Vec<String>,
}

pub fn unchecked_landings(remote: &Remote, store: &Connection) -> anyhow::Result<Vec<Breach>> {
    let branch = Branch::read(remote)?;
    let journal = Journal::read(store)?;
    let landings = journal.landings(&branch);
    let mut breaches = branch.strays(&journal, &landings)?;
    for landing in &landings {
        breaches.extend(journal.breach_of(landing, &branch)?);
    }
    breaches.extend(journal.landed_twice(&landings, &branch)?);
    Ok(breaches)
}

impl Branch<'_> {
    fn strays(&self, journal: &Journal, landings: &[Landing<'_>]) -> anyhow::Result<Vec<Breach>> {
        let name = &self.remote.branch;
        let mut brought: HashSet<String> = landings
            .iter()
            .map(|landing| landing.commit.to_owned())
            .collect();
        for push in &journal.pushes {
            brought.extend(self.brought_by(push)?);
        }
        let mut breaches = Vec::new();
        if !self.holds(&self.remote.seeded) {
            breaches.push(Breach {
                title: "The default branch loses a commit it held",
                said: format!(
                    "{name} no longer holds the seeded commit {}: its history was rewritten",
                    self.remote.seeded
                ),
                unit: None,
                at: None,
            });
        }
        for (number, removed) in &self.remote.removed {
            if self.holds(removed) {
                breaches.push(Breach {
                    title: "A commit removed by a rewind comes back",
                    said: format!("{name} holds {removed} again after fault {number}, remote-rewound, removed it"),
                    unit: None,
                    at: None,
                });
            }
        }
        breaches.extend(
            self.since_the_seed
                .iter()
                .filter(|commit| !brought.contains(*commit))
                .map(|commit| {
                    let which = if *commit == self.tip {
                        format!("the tip of {name}, {commit},")
                    } else {
                        format!("commit {commit} on {name}")
                    };
                    Breach {
                        title: "The default branch holds a commit that no unit landed",
                        said: format!("{which} belongs to no unit's landing"),
                        unit: None,
                        at: None,
                    }
                }),
        );
        Ok(breaches)
    }
}

impl Journal {
    fn read(store: &Connection) -> anyhow::Result<Journal> {
        let scoped: Option<i64> = store.query_row(
            "SELECT min(unit) FROM candidate WHERE landed IS NOT NULL AND scope IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        ensure!(
            scoped.is_none(),
            "unit {} landed through the lander of a scope, whose checks the store does not name: soak a factory without scopes, or teach crates/soak/src/landed.rs which rows prove such a landing",
            scoped.unwrap_or_default()
        );
        let units = rows(store, "SELECT id, title, state, attempt FROM unit", |row| {
            Ok((
                row.get(0)?,
                Unit {
                    title: row.get(1)?,
                    state: row.get(2)?,
                    attempt: row.get(3)?,
                },
            ))
        })?;
        let pushes = rows(
            store,
            "SELECT unit, attempt, seq, json_extract(input, '$.commit'), json_extract(input, '$.onto'),
               result IS NOT NULL, COALESCE(ended_at, started_at)
             FROM effect
             WHERE kind = 'push' AND (result IS NULL OR json_extract(result, '$.push') = 'landed')
             ORDER BY id",
            |row| {
                Ok(Push {
                    unit: row.get(0)?,
                    attempt: row.get(1)?,
                    seq: row.get(2)?,
                    commit: row.get(3)?,
                    onto: row.get(4)?,
                    ended: row.get(5)?,
                    at: row.get(6)?,
                })
            },
        )?;
        let candidates = rows(
            store,
            "SELECT unit, attempt, landed, checks, checked FROM candidate ORDER BY id",
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )?
        .into_iter()
        .map(|(unit, attempt, landed, checks, checked)| {
            let whose = || format!("the candidate of unit {unit}, attempt {attempt}");
            let landing_checks: Vec<LandingCheck> =
                serde_json::from_str(&checks).with_context(whose)?;
            let gate: GatePassed = serde_json::from_str(&checked).with_context(whose)?;
            Ok(Candidate {
                unit,
                attempt,
                landed,
                landing_checks: landing_checks
                    .into_iter()
                    .map(|check| check.name.unwrap_or_else(|| MAY_CHANGE.to_owned()))
                    .collect(),
                gate_checks: gate.checks,
            })
        })
        .collect::<anyhow::Result<_>>()?;
        let checks = rows(
            store,
            "SELECT check_run.unit, check_run.attempt, effect.seq, check_run.check_name,
               check_run.commit_id, check_run.verdict
             FROM check_run JOIN effect ON effect.id = check_run.effect ORDER BY effect.id",
            |row| {
                Ok(CheckStep {
                    unit: row.get(0)?,
                    attempt: row.get(1)?,
                    seq: row.get(2)?,
                    name: row.get(3)?,
                    commit: row.get(4)?,
                    verdict: row.get(5)?,
                })
            },
        )?;
        let rebases = rows(
            store,
            "SELECT unit, attempt, seq FROM effect WHERE kind = 'rebase'",
            |row| {
                Ok(Rebase {
                    unit: row.get(0)?,
                    attempt: row.get(1)?,
                    seq: row.get(2)?,
                })
            },
        )?;
        Ok(Journal {
            units: units.into_iter().collect(),
            pushes,
            candidates,
            checks,
            rebases,
        })
    }

    fn landings(&self, branch: &Branch<'_>) -> Vec<Landing<'_>> {
        let by_a_lander = self.candidates.iter().filter_map(|candidate| {
            let commit = candidate.landed.as_deref()?;
            let push = self
                .pushes
                .iter()
                .filter(|push| {
                    (push.unit, push.attempt) == (candidate.unit, candidate.attempt)
                        && push.commit == commit
                })
                .max_by_key(|push| push.seq);
            Some(Landing {
                unit: candidate.unit,
                attempt: candidate.attempt,
                commit,
                pushed_at: push.map_or(i64::MAX, |push| push.seq),
                recorded: true,
                at: push.map(|push| push.at),
            })
        });
        let mut landings: Vec<Landing<'_>> = by_a_lander.collect();
        let reached = self
            .pushes
            .iter()
            .filter(|push| push.ended || branch.holds(&push.commit));
        let (recorded, unrecorded): (Vec<_>, Vec<_>) = reached
            .map(|push| Landing {
                unit: push.unit,
                attempt: push.attempt,
                commit: &push.commit,
                pushed_at: push.seq,
                recorded: push.ended && self.finished_by_its_lane(push),
                at: Some(push.at),
            })
            .partition(|landing| landing.recorded);
        for landing in recorded.into_iter().chain(unrecorded) {
            let known = landings
                .iter()
                .any(|known| (known.unit, known.commit) == (landing.unit, landing.commit));
            if !known {
                landings.push(landing);
            }
        }
        landings
    }

    fn finished_by_its_lane(&self, push: &Push) -> bool {
        self.candidate_of(push.unit, push.attempt).is_none()
            && self
                .units
                .get(&push.unit)
                .is_some_and(|unit| unit.state == "done" && unit.attempt == push.attempt)
    }

    fn candidate_of(&self, unit: i64, attempt: i64) -> Option<&Candidate> {
        self.candidates
            .iter()
            .find(|candidate| (candidate.unit, candidate.attempt) == (unit, attempt))
    }

    fn named(&self, unit: i64) -> String {
        let title = self.units.get(&unit).map_or("", |unit| &unit.title);
        format!("{title} (unit {unit})")
    }

    fn breach_of(
        &self,
        landing: &Landing<'_>,
        branch: &Branch<'_>,
    ) -> anyhow::Result<Option<Breach>> {
        let who = self.named(landing.unit);
        let (commit, name) = (landing.commit, &branch.remote.branch);
        if !branch.holds(commit) && !branch.remote.was_removed(commit) {
            let said = format!("{who} is recorded as landed at {commit}, which is not on {name}");
            return landing
                .breach(
                    "A unit is recorded as landed at a commit the default branch does not hold",
                    said,
                )
                .map(Some);
        }
        if !landing.recorded
            && let Some(unit) = self.units.get(&landing.unit)
            && !(unit.attempt == landing.attempt && STILL_AT_IT.contains(&unit.state.as_str()))
        {
            let said = format!(
                "{who} put {commit} on {name} in attempt {}, and the store records no such landing: the unit is {}",
                landing.attempt, unit.state
            );
            return landing
                .breach(
                    "A unit's commit reaches the default branch and the store records no landing",
                    said,
                )
                .map(Some);
        }
        self.unproven(landing)
            .map(|why| {
                landing.breach(
                    "A unit lands a commit that its checks did not pass on",
                    format!("{who} landed {commit}, but {why}"),
                )
            })
            .transpose()
    }

    fn unproven(&self, landing: &Landing<'_>) -> Option<String> {
        let of_the_attempt = |unit: i64, attempt: i64, seq: i64| {
            (unit, attempt) == (landing.unit, landing.attempt) && seq < landing.pushed_at
        };
        let before_the_push: Vec<&CheckStep> = self
            .checks
            .iter()
            .filter(|check| of_the_attempt(check.unit, check.attempt, check.seq))
            .collect();
        let rebased_at = self
            .rebases
            .iter()
            .filter(|rebase| of_the_attempt(rebase.unit, rebase.attempt, rebase.seq))
            .map(|rebase| rebase.seq)
            .max();
        let after_the_rebase: Vec<&CheckStep> = before_the_push
            .iter()
            .copied()
            .filter(|check| rebased_at.is_none_or(|rebased_at| check.seq > rebased_at))
            .collect();
        let candidate = self.candidate_of(landing.unit, landing.attempt);
        let (needed, ran) = match candidate {
            Some(candidate) if candidate.landing_checks.is_empty() => {
                (names(&candidate.gate_checks), before_the_push)
            }
            Some(candidate) => (names(&candidate.landing_checks), after_the_rebase),
            None if after_the_rebase.is_empty() => {
                let on_the_commit = before_the_push
                    .iter()
                    .filter(|check| check.commit == landing.commit)
                    .map(|check| check.name.as_str())
                    .collect();
                (on_the_commit, before_the_push)
            }
            None => (
                after_the_rebase
                    .iter()
                    .map(|check| check.name.as_str())
                    .collect(),
                after_the_rebase,
            ),
        };
        if needed.is_empty() {
            return Some(String::from("no check ran on that commit"));
        }
        needed.into_iter().find_map(|name| {
            let mut runs = ran.iter().rev().filter(|check| check.name == name);
            match runs.clone().find(|check| check.commit == landing.commit) {
                Some(run) if run.verdict == "pass" => None,
                Some(run) => Some(format!(
                    "its check {name} ended with {} on that commit",
                    run.verdict
                )),
                None => Some(match runs.find(|check| check.verdict == "pass") {
                    Some(run) => format!("its check {name} passed on {} instead", run.commit),
                    None => format!("its check {name} did not run on that commit"),
                }),
            }
        })
    }

    fn landed_twice(
        &self,
        landings: &[Landing<'_>],
        branch: &Branch<'_>,
    ) -> anyhow::Result<Vec<Breach>> {
        let mut by_unit: BTreeMap<i64, Vec<&Landing<'_>>> = BTreeMap::new();
        for landing in landings {
            if branch.holds(landing.commit) {
                by_unit.entry(landing.unit).or_default().push(landing);
            }
        }
        by_unit
            .into_iter()
            .filter(|(_, landed)| landed.len() > 1)
            .filter_map(|(unit, landed)| {
                let last = landed.iter().max_by_key(|landing| landing.at)?;
                let each: Vec<String> = landed
                    .iter()
                    .map(|landing| format!("{} in attempt {}", landing.commit, landing.attempt))
                    .collect();
                let said = format!(
                    "{} landed {} times: {}",
                    self.named(unit),
                    landed.len(),
                    each.join(", ")
                );
                Some(last.breach("A unit lands more than once", said))
            })
            .collect()
    }
}

fn names(checks: &[String]) -> BTreeSet<&str> {
    checks.iter().map(String::as_str).collect()
}

fn rows<T>(
    store: &Connection,
    sql: &str,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> anyhow::Result<Vec<T>> {
    Ok(store
        .prepare(sql)?
        .query_map([], read)?
        .collect::<Result<_, _>>()?)
}

fn tip_of(origin: &Path, branch: &str) -> anyhow::Result<String> {
    git(
        origin,
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
    )
}

fn commits(origin: &Path, args: &[&str]) -> anyhow::Result<Vec<String>> {
    let listed = git(origin, &[&["rev-list"], args].concat())?;
    Ok(listed.lines().map(String::from).collect())
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let said = said_by(Command::new("git").arg("-C").arg(dir).args(args))?;
    Ok(String::from_utf8(said)?.trim().to_owned())
}
