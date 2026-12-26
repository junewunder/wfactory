use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, params};
use tracker::UnitId;

use crate::Error;
use crate::fence::CLAIM_TRAILER;
use crate::git::Git;
use crate::recorded::{left_by_sessions, recorded};
use crate::workspace::{TIP_STEP, WORKSPACE_STEP};

const SPANS_ASKED_AT_ONCE: usize = 500;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitsOfCommit {
    pub units: BTreeSet<UnitId>,
    pub claimed_elsewhere: BTreeSet<String>,
}

struct Span {
    unit: UnitId,
    after: String,
    tip: String,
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

fn spans(conn: &Connection) -> Result<Vec<Span>, Error> {
    Ok(conn
        .prepare(
            "SELECT unit, base, commit_sha FROM candidate WHERE base != commit_sha
             UNION SELECT effect.unit, json_extract(effect.result, '$.base') AS after,
                          'refs/heads/' || branch.name
                   FROM effect JOIN branch ON branch.unit = effect.unit
                   WHERE effect.kind IN (?1, ?2) AND after IS NOT NULL",
        )?
        .query_map(params![WORKSPACE_STEP, TIP_STEP], |row| {
            Ok(Span {
                unit: UnitId(row.get(0)?),
                after: row.get(1)?,
                tip: row.get(2)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

fn on_the_way_to_what_units_made(
    conn: &Connection,
    git: &Git<'_>,
    root: &Path,
    commit: &str,
) -> Result<BTreeSet<UnitId>, Error> {
    let mut spans = spans(conn)?;
    let branches = git.run(
        root,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
        ],
    )?;
    let tips: HashMap<&str, &str> = branches
        .lines()
        .filter_map(|line| line.split_once(' '))
        .collect();
    for span in &mut spans {
        if let Some(tip) = tips.get(span.tip.as_str()) {
            (*tip).clone_into(&mut span.tip);
        }
    }
    let ends: BTreeSet<&str> = spans.iter().map(|span| span.tip.as_str()).collect();
    let ends: Vec<&str> = ends
        .into_iter()
        .filter(|end| !end.starts_with("refs/"))
        .collect();
    let is_before_it = format!("{commit}^@");
    let mut first_parents: HashMap<String, String> = HashMap::new();
    for ends in ends.chunks(SPANS_ASKED_AT_ONCE) {
        let mut asked = vec![
            "rev-list",
            "--ignore-missing",
            "--first-parent",
            "--parents",
        ];
        asked.extend(ends);
        asked.extend(["--not", &is_before_it, "--"]);
        for line in git.run(root, &asked)?.lines() {
            let mut ids = line.split(' ');
            if let (Some(id), Some(parent)) = (ids.next(), ids.next()) {
                first_parents.insert(id.to_owned(), parent.to_owned());
            }
        }
    }
    let passes = |span: &Span| {
        let mut at = span.tip.as_str();
        while at != span.after {
            if at == commit {
                return true;
            }
            match first_parents.get(at) {
                Some(parent) => at = parent,
                None => return false,
            }
        }
        false
    };
    Ok(spans
        .iter()
        .filter(|span| passes(span))
        .map(|span| span.unit)
        .collect())
}
