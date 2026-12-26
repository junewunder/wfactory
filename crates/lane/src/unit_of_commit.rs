use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, params};
use tracker::{LANDING_PUSH_STEP, PULL_REQUEST_STEP, UnitId};

use crate::Error;
use crate::fence::CLAIM_TRAILER;
use crate::git::Git;
use crate::pull_request::PULL_REQUEST_PUSH_STEP;
use crate::recorded::{left_by_sessions, recorded};
use crate::session::SESSION_STEP;
use crate::workspace::{REBASE_START_STEP, REBASE_STEP, TIP_STEP, WORKSPACE_STEP};

const ENDS_ASKED_AT_ONCE: usize = 500;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitsOfCommit {
    pub units: BTreeSet<UnitId>,
    pub claimed_elsewhere: BTreeSet<String>,
}

type Attempt = (UnitId, u32);

#[derive(Default)]
struct Did {
    began_on: BTreeSet<String>,
    left_off_at: BTreeSet<String>,
    landed: BTreeSet<String>,
    its_branch: Option<String>,
    lands_on: Option<String>,
}

pub fn units_of_commit(
    conn: &Connection,
    root: &Path,
    commit: &str,
    git_limit: Duration,
) -> Result<UnitsOfCommit, Error> {
    let git = Git::limited_to(git_limit);
    let mut found = UnitsOfCommit::default();
    let mut on_record = recorded(conn)?;
    on_record.extend(left_by_sessions(conn)?);
    let its = on_record.into_iter().filter(|(_, made, _)| made == commit);
    found.units.extend(its.map(|(unit, _, _)| unit));
    found.units.extend(units_that(
        conn,
        "SELECT unit FROM fence WHERE claim = ?1",
        commit,
    )?);
    let trailer = format!("--format=%(trailers:key={CLAIM_TRAILER},valueonly)");
    let claims = git.run(
        root,
        &["log", "-1", "--no-show-signature", &trailer, commit, "--"],
    )?;
    for key in claims.lines().map(str::trim).filter(|key| !key.is_empty()) {
        let units = units_that(
            conn,
            "SELECT id FROM unit WHERE key = ?1 COLLATE NOCASE",
            key,
        )?;
        if units.is_empty() {
            found.claimed_elsewhere.insert(key.to_owned());
        }
        found.units.extend(units);
    }
    if found == UnitsOfCommit::default() {
        found.units = on_the_way_to_what_units_made(conn, &git, root, commit)?;
    }
    Ok(found)
}

fn units_that(conn: &Connection, are: &str, text: &str) -> Result<Vec<UnitId>, Error> {
    Ok(conn
        .prepare_cached(are)?
        .query_map([text], |row| Ok(UnitId(row.get(0)?)))?
        .collect::<Result<_, _>>()?)
}

fn in_each_attempt(
    conn: &Connection,
    asked: &str,
    kinds: impl rusqlite::Params,
) -> Result<Vec<(Attempt, String)>, Error> {
    Ok(conn
        .prepare(asked)?
        .query_map(kinds, |row| {
            Ok(((UnitId(row.get(0)?), row.get(1)?), row.get(2)?))
        })?
        .collect::<Result<_, _>>()?)
}

fn what_each_attempt_did(conn: &Connection) -> Result<BTreeMap<Attempt, Did>, Error> {
    let mut did: BTreeMap<Attempt, Did> = BTreeMap::new();
    for (attempt, commit) in in_each_attempt(
        conn,
        "SELECT unit, attempt, base FROM candidate
         UNION SELECT unit, attempt, json_extract(result, '$.base') AS at FROM effect
               WHERE kind IN (?1, ?2) AND at IS NOT NULL
         UNION SELECT unit, attempt, json_extract(result, '$.head') AS at FROM effect
               WHERE kind IN (?1, ?2) AND at IS NOT NULL
         UNION SELECT unit, attempt, json_extract(result, '$.onto') AS at FROM effect
               WHERE kind IN (?3, ?4) AND at IS NOT NULL
         UNION SELECT unit, attempt, json_extract(input, '$.onto') AS at FROM effect
               WHERE kind = ?5 AND at IS NOT NULL
         UNION SELECT effect.unit, effect.attempt, starts_from FROM effect
               JOIN unit ON unit.id = effect.unit
               WHERE effect.kind = ?1 AND starts_from IS NOT NULL",
        params![
            WORKSPACE_STEP,
            TIP_STEP,
            REBASE_START_STEP,
            REBASE_STEP,
            LANDING_PUSH_STEP
        ],
    )? {
        did.entry(attempt).or_default().began_on.insert(commit);
    }
    for (attempt, commit) in in_each_attempt(
        conn,
        "SELECT unit, attempt, commit_sha FROM candidate
         UNION SELECT unit, attempt, coalesce(json_extract(result, '$.commit'),
                                              json_extract(result, '$.kept')) AS at FROM effect
               WHERE kind = ?1 AND at IS NOT NULL
         UNION SELECT unit, attempt, json_extract(result, '$.head') AS at FROM effect
               WHERE kind IN (?2, ?3, ?4) AND at IS NOT NULL",
        params![
            SESSION_STEP,
            REBASE_STEP,
            PULL_REQUEST_STEP,
            PULL_REQUEST_PUSH_STEP
        ],
    )? {
        did.entry(attempt).or_default().left_off_at.insert(commit);
    }
    for (attempt, commit) in in_each_attempt(
        conn,
        "SELECT unit, attempt, json_extract(input, '$.commit') AS at FROM effect
         WHERE kind = ?1 AND at IS NOT NULL",
        params![LANDING_PUSH_STEP],
    )? {
        did.entry(attempt).or_default().landed.insert(commit);
    }
    for (attempt, branch) in in_each_attempt(
        conn,
        "SELECT effect.unit, max(effect.attempt), 'refs/heads/' || branch.name
         FROM effect JOIN branch ON branch.unit = effect.unit
         WHERE effect.kind IN (?1, ?2) AND result IS NOT NULL GROUP BY effect.unit",
        params![WORKSPACE_STEP, TIP_STEP],
    )? {
        did.entry(attempt).or_default().its_branch = Some(branch);
    }
    for (attempt, upstream) in in_each_attempt(
        conn,
        "SELECT unit, attempt, 'refs/remotes/' || json_extract(input, '$.remote') || '/'
                               || json_extract(input, '$.branch') AS at FROM effect
         WHERE kind IN (?1, ?2) AND at IS NOT NULL",
        params![WORKSPACE_STEP, TIP_STEP],
    )? {
        did.entry(attempt).or_default().lands_on = Some(upstream);
    }
    Ok(did)
}

struct Repository<'g> {
    git: &'g Git<'g>,
    root: &'g Path,
}

impl Repository<'_> {
    fn branches(&self) -> Result<HashMap<String, String>, Error> {
        let asked = [
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
        ];
        let branches = self.git.run(self.root, &asked)?;
        let named = branches.lines().filter_map(|line| line.split_once(' '));
        Ok(named
            .map(|(name, tip)| (name.to_owned(), tip.to_owned()))
            .collect())
    }

    fn first_parents_down_to(
        &self,
        commit: &str,
        ends: &BTreeSet<&str>,
    ) -> Result<HashMap<String, String>, Error> {
        let is_before_it = format!("{commit}^@");
        let mut first_parents = HashMap::new();
        let ends: Vec<&str> = ends.iter().copied().collect();
        for ends in ends.chunks(ENDS_ASKED_AT_ONCE) {
            let mut asked = vec![
                "rev-list",
                "--ignore-missing",
                "--first-parent",
                "--parents",
            ];
            asked.extend(ends);
            asked.extend(["--not", &is_before_it, "--"]);
            for line in self.git.run(self.root, &asked)?.lines() {
                let mut ids = line.split(' ');
                if let (Some(id), Some(parent)) = (ids.next(), ids.next()) {
                    first_parents.insert(id.to_owned(), parent.to_owned());
                }
            }
        }
        Ok(first_parents)
    }

    fn is_held_by_one_of(&self, commit: &str, others: &BTreeSet<String>) -> Result<bool, Error> {
        let mut asked = vec![
            "rev-list",
            "--ignore-missing",
            "--max-count=1",
            commit,
            "--not",
        ];
        asked.extend(others.iter().map(String::as_str));
        asked.push("--");
        Ok(self.git.run(self.root, &asked)?.is_empty())
    }

    fn is_on_the_line_of(&self, commit: &str, upstream: &str) -> Result<bool, Error> {
        let named = ["rev-parse", "--verify", "--quiet", upstream];
        let tip = self.git.ran(self.root, &named)?;
        if tip.code != Some(0) {
            return Ok(false);
        }
        let tip = tip.stdout.trim();
        let first_parents = self.first_parents_down_to(commit, &BTreeSet::from([tip]))?;
        Ok(leads_to(commit, tip, &first_parents))
    }
}

fn leads_to(commit: &str, end: &str, first_parents: &HashMap<String, String>) -> bool {
    let mut at = end;
    while at != commit {
        match first_parents.get(at) {
            Some(parent) => at = parent,
            None => return false,
        }
    }
    true
}

fn on_the_way_to_what_units_made(
    conn: &Connection,
    git: &Git<'_>,
    root: &Path,
    commit: &str,
) -> Result<BTreeSet<UnitId>, Error> {
    let repository = Repository { git, root };
    let mut did = what_each_attempt_did(conn)?;
    let branches = repository.branches()?;
    for did in did.values_mut() {
        let tip = did.its_branch.as_ref().and_then(|name| branches.get(name));
        did.left_off_at.extend(tip.cloned());
    }
    let ends = did
        .values()
        .flat_map(|did| did.left_off_at.union(&did.landed))
        .map(String::as_str)
        .collect();
    let first_parents = repository.first_parents_down_to(commit, &ends)?;
    let one_leads_to_it = |ends: &BTreeSet<String>| {
        let mut ends = ends.iter();
        ends.any(|end| leads_to(commit, end, &first_parents))
    };
    let mut found = BTreeSet::new();
    let mut came_by_the_line: HashMap<&str, bool> = HashMap::new();
    for ((unit, _), did) in &did {
        let was_landed_by_it = one_leads_to_it(&did.landed);
        if found.contains(unit)
            || did.began_on.is_empty()
            || !(was_landed_by_it || one_leads_to_it(&did.left_off_at))
            || repository.is_held_by_one_of(commit, &did.began_on)?
        {
            continue;
        }
        if let Some(upstream) = did.lands_on.as_deref().filter(|_| !was_landed_by_it) {
            let came_by_it = match came_by_the_line.get(upstream) {
                Some(known) => *known,
                None => repository.is_on_the_line_of(commit, upstream)?,
            };
            came_by_the_line.insert(upstream, came_by_it);
            if came_by_it {
                continue;
            }
        }
        found.insert(*unit);
    }
    Ok(found)
}
