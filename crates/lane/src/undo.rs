use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use machines::unit::State;
use rusqlite::params;
use store::Store;
use tracker::{LandingStep, Unit, UnitId};

use crate::git::{Git, ToolError};
use crate::landed_change::{Change, Landings, Range};
use crate::recorded::{NotSure, Records};

pub const UNDO_REFS: &str = "refs/wf/undo/";

pub fn undo_ref(undone: UnitId) -> String {
    format!("{UNDO_REFS}t{undone}")
}

#[derive(Debug, Clone, Copy)]
pub struct Undoing<'a> {
    pub commits: &'a crate::Commits,
    pub root: &'a Path,
    pub remote: Option<&'a str>,
    pub branch: &'a str,
    pub git_limit: std::time::Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undone {
    pub landed: Vec<String>,
    pub commits: Vec<String>,
    pub not_sure: Vec<NotSure>,
    pub tip: String,
    pub revert: Revert,
    pub reports: Vec<String>,
    pub later: Vec<LaterUnit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Revert {
    Made { commit: String, git_ref: String },
    Conflicts { files: Vec<String> },
    NotSureWhatIsItsOwn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaterUnit {
    pub unit: UnitId,
    pub title: String,
    pub landed: String,
    pub files: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum NotUndone {
    #[error("unit {unit} {title:?} has not landed, so there is nothing to undo: {instead}")]
    NotLanded {
        unit: UnitId,
        title: String,
        instead: String,
    },
    #[error(
        "unit {unit} landed as {commit}, and wf finds no change of its own in that, so it makes no revert: if the branch does hold the unit's change, something else brought it, so find its commits with git log {commit} and add a unit that takes them out"
    )]
    NoChangeOfItsOwn { unit: UnitId, commit: String },
    #[error(
        "unit {unit} landed as {commit}, which {branch} does not hold: if this checkout is behind, run git fetch; if the branch was moved back, the change is already gone from it"
    )]
    NotOnTheBranch {
        unit: UnitId,
        commit: String,
        branch: String,
    },
    #[error("{branch} holds nothing of unit {unit} any more, so there is nothing left to undo")]
    GoneAlready { unit: UnitId, branch: String },
    #[error(transparent)]
    Tool(#[from] ToolError),
    #[error(transparent)]
    Tracker(#[from] tracker::Error),
    #[error(transparent)]
    Store(#[from] store::Error),
    #[error("the state database: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

fn instead_of_undoing(unit: &Unit) -> String {
    let id = unit.id;
    match unit.state {
        State::Queued | State::Stuck | State::Parked | State::ReadyToLand | State::Waiting => {
            format!(
                "it is {}, so drop it with tracker drop {id} --note WHY",
                unit.state
            )
        }
        State::Claimed => format!(
            "a lane is working it, so call that off with tracker drop {id} --note WHY, or undo it once it has landed"
        ),
        State::Parking | State::Dropping | State::Requeueing => format!(
            "its attempt was called off and is being stopped, so look at it with tracker show {id} once that is over"
        ),
        State::Landing => format!(
            "it is landing now, so stop that with tracker recall {id} --note WHY, or undo it once it has landed"
        ),
        State::Recalling => format!(
            "its landing is being stopped, so look at it with tracker show {id} once that is over"
        ),
        State::Done => String::from("it finished without a commit on the branch"),
        State::Dropped => String::from("it was dropped without landing"),
    }
}

pub fn undo(
    store: &Store,
    asked: &Undoing<'_>,
    unit: &Unit,
    why: &str,
) -> Result<Undone, NotUndone> {
    let conn = store.sql()?;
    let recorded = tracker::landings(conn)?;
    let not_landed = || NotUndone::NotLanded {
        unit: unit.id,
        title: unit.title.clone(),
        instead: instead_of_undoing(unit),
    };
    if !matches!(unit.state, State::Done | State::Dropped)
        && !recorded.iter().any(|step| step.unit == unit.id)
    {
        return Err(not_landed());
    }
    let git = Git::limited_to(asked.git_limit).with_commits(asked.commits);
    let root = asked.root;
    if let Some(remote) = asked.remote {
        git.run(root, &["fetch", "-q", remote])?;
    }
    let tip = git.run(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{}^{{commit}}", asked.branch),
        ],
    )?;
    let landings = Landings { conn, git, root };
    for step in recorded.iter().filter(|step| step.unit == unit.id) {
        if !landings.has(&step.commit)? || !landings.holds(&tip, &step.commit)? {
            return Err(NotUndone::NotOnTheBranch {
                unit: unit.id,
                commit: step.commit.clone(),
                branch: asked.branch.to_owned(),
            });
        }
    }
    let all = with_unanswered_pushes(&landings, recorded, &tip)?;
    let own: Vec<&LandingStep> = all.iter().filter(|step| step.unit == unit.id).collect();
    let Some(newest) = own.last().copied() else {
        return Err(not_landed());
    };
    let landed: Vec<&LandingStep> = own.into_iter().filter(|s| !s.added_nothing()).collect();
    let records = Records::read(&landings, unit.id)?;
    let nothing_of_its_own = || NotUndone::NoChangeOfItsOwn {
        unit: unit.id,
        commit: newest.commit.clone(),
    };
    let mut change = landings
        .change_of(&landed, &records, &tip)?
        .ok_or_else(nothing_of_its_own)?;
    change
        .not_sure
        .extend(landings.begun_off_the_branch(&records, &all)?);
    if let Some(range) = &change.range {
        let taken_in = landings.taken_in(&records, range, &all, &change.not_sure)?;
        change.not_sure.extend(taken_in);
    }
    let landed: Vec<String> = if landed.is_empty() {
        vec![newest.commit.clone()]
    } else {
        landed.iter().map(|step| step.commit.clone()).collect()
    };
    let revert = match &change.range {
        Some(range) if change.not_sure.is_empty() => {
            if change.files.is_empty() {
                return Err(nothing_of_its_own());
            }
            reverted(&landings, asked, unit, range, &landed, &tip, why)?
        }
        _ => Revert::NotSureWhatIsItsOwn,
    };
    let git_ref = undo_ref(unit.id);
    let (commit, conflicts) = match &revert {
        Revert::Made { commit, .. } => {
            git.run(root, &["update-ref", &git_ref, commit])?;
            (Some(commit.as_str()), None)
        }
        Revert::Conflicts { .. } | Revert::NotSureWhatIsItsOwn => {
            git.run(root, &["update-ref", "-d", &git_ref])?;
            let conflicts = match &revert {
                Revert::Conflicts { files } => Some(files.join(" ")),
                _ => None,
            };
            (None, conflicts)
        }
    };
    tracing::info!(
        name: "undo.made",
        undone = unit.id.0,
        tip,
        commit,
        conflicts,
        not_sure = change.not_sure.len(),
        why,
        "undo.made"
    );
    let later = later_units(&landings, &all, unit.id, &change, &tip)?;
    Ok(Undone {
        landed,
        commits: change.sure,
        not_sure: change.not_sure,
        tip,
        revert,
        reports: reports_of(store, newest)?,
        later,
    })
}

fn with_unanswered_pushes(
    landings: &Landings<'_>,
    mut all: Vec<LandingStep>,
    tip: &str,
) -> Result<Vec<LandingStep>, NotUndone> {
    for push in tracker::unanswered_pushes(landings.conn)? {
        let known = all.iter().any(|step| {
            step.unit == push.unit && step.commit == push.commit && !step.added_nothing()
        });
        if !known
            && !push.added_nothing()
            && landings.has(&push.commit)?
            && landings.holds(tip, &push.commit)?
        {
            all.push(push);
        }
    }
    all.sort_by_key(|step| step.effect);
    Ok(all)
}

fn reverted(
    landings: &Landings<'_>,
    asked: &Undoing<'_>,
    unit: &Unit,
    range: &Range,
    landed: &[String],
    tip: &str,
    why: &str,
) -> Result<Revert, NotUndone> {
    let tree = match landings.merged(&range.after, tip, &range.before)? {
        Ok(tree) => tree,
        Err(files) => return Ok(Revert::Conflicts { files }),
    };
    if tree == landings.tree_of(tip)? {
        return Err(NotUndone::GoneAlready {
            unit: unit.id,
            branch: asked.branch.to_owned(),
        });
    }
    let message = format!(
        "Undo unit {}: {}\n\n{why}\n\nIt landed as {}.",
        unit.id,
        unit.title,
        landed.join(", ")
    );
    Ok(Revert::Made {
        commit: landings.commit(&tree, tip, &message)?,
        git_ref: undo_ref(unit.id),
    })
}

fn later_units(
    landings: &Landings<'_>,
    all: &[LandingStep],
    undone: UnitId,
    change: &Change,
    tip: &str,
) -> Result<Vec<LaterUnit>, NotUndone> {
    let since = landings.between(&change.first, tip)?;
    let mut found: BTreeMap<UnitId, (String, BTreeSet<String>)> = BTreeMap::new();
    for step in all {
        if step.unit == undone || step.added_nothing() || !since.contains(&step.commit) {
            continue;
        }
        let touched = landings.files_of(step)?;
        let mut shared = touched.intersection(&change.files).cloned().peekable();
        if shared.peek().is_some() {
            let (landed, files) = found.entry(step.unit).or_default();
            landed.clone_from(&step.commit);
            files.extend(shared);
        }
    }
    found
        .into_iter()
        .map(|(unit, (landed, files))| {
            let title = landings.conn.query_row(
                "SELECT title FROM unit WHERE id = ?1",
                params![unit.0],
                |row| row.get(0),
            )?;
            Ok(LaterUnit {
                unit,
                title,
                landed,
                files: files.into_iter().collect(),
            })
        })
        .collect()
}

fn reports_of(store: &Store, landing: &LandingStep) -> Result<Vec<String>, NotUndone> {
    Ok(store
        .sql()?
        .prepare(
            "SELECT json_extract(result, '$.report') FROM effect
             WHERE unit = ?1 AND attempt = ?2 AND id < ?3 AND kind = ?4
               AND json_extract(result, '$.said') = 'done' ORDER BY id",
        )?
        .query_map(
            params![
                landing.unit.0,
                landing.attempt,
                landing.effect,
                crate::session::SESSION_STEP
            ],
            |row| row.get(0),
        )?
        .collect::<Result<_, _>>()?)
}
