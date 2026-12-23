use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use machines::unit::State;
use rusqlite::params;
use store::Store;
use tracker::{LandingStep, Unit, UnitId};

use crate::git::{Git, ToolError};
use crate::landed_change::{Change, Found, Landings, Mixed};
use crate::made_by::Brought;

pub const UNDO_REFS: &str = "refs/wf/undo/";

pub fn undo_ref(undone: UnitId) -> String {
    format!("{UNDO_REFS}t{undone}")
}

#[derive(Debug, Clone, Copy)]
pub struct Undoing<'a> {
    pub root: &'a Path,
    pub remote: Option<&'a str>,
    pub branch: &'a str,
    pub git_limit: std::time::Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undone {
    pub landed: Vec<String>,
    pub commits: Vec<String>,
    pub left_beside: Vec<String>,
    pub mixed_with: Vec<UnitId>,
    pub tip: String,
    pub revert: Revert,
    pub reports: Vec<String>,
    pub later: Vec<LaterUnit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Revert {
    Made { commit: String, git_ref: String },
    Conflicts { files: Vec<String> },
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
        "unit {unit} landed as {commit}, and wf finds no change of its own in that, so it makes no revert: if the branch does hold the unit's change, it came there without wf, so find its commits with git log {commit} and add a unit that takes them out"
    )]
    NoChangeOfItsOwn { unit: UnitId, commit: String },
    #[error(
        "unit {unit} landed as {commit}, and all wf finds in that is work of {}, so it makes no revert: to take that work out, run {}, which works once the unit it names is done or dropped",
        others.iter().map(|other| format!("unit {other}")).collect::<Vec<_>>().join(", "),
        others.iter().map(|other| format!("tracker undo {other} --note WHY")).collect::<Vec<_>>().join(" and ")
    )]
    OnlyWorkOfOthers {
        unit: UnitId,
        commit: String,
        others: BTreeSet<UnitId>,
    },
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
    #[error(
        "unit {unit} landed by pull request #{number} as {commit}, and without the pull request's head{} nothing tells how many commits are its own: run git fetch {remote} refs/pull/{number}/head, then undo it again", head.as_ref().map(|head| format!(" {head}")).unwrap_or_default()
    )]
    HeadMissing {
        unit: UnitId,
        number: u64,
        head: Option<String>,
        commit: String,
        remote: String,
    },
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
            "a lane is working it, so let that attempt end, then drop it with tracker drop {id} --note WHY, or undo it once it has landed"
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
    let git = Git::limited_to(asked.git_limit);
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
    let landings = Landings {
        conn,
        git,
        root,
        remote: asked.remote,
    };
    for step in recorded.iter().filter(|step| step.unit == unit.id) {
        if !landings.has(&step.commit)?
            || !crate::pull_request::is_ancestor(&git, root, &step.commit, &tip)?
        {
            return Err(NotUndone::NotOnTheBranch {
                unit: unit.id,
                commit: step.commit.clone(),
                branch: asked.branch.to_owned(),
            });
        }
    }
    let all = with_unanswered_pushes(&landings, recorded, &tip)?;
    let brought = landings.brought(&all, &tip)?;
    let mut own = landings.carried_in_by_others(unit.id, &all, &brought)?;
    own.extend(all.iter().filter(|step| step.unit == unit.id).cloned());
    own.sort_by_key(|step| step.effect);
    let Some(newest) = own.last() else {
        return Err(not_landed());
    };
    let mut parts = Vec::new();
    let mut unclear = BTreeSet::new();
    let mut mixed_with = BTreeSet::new();
    let mut only_brought_along = BTreeSet::new();
    for step in &own {
        match landings.change_of(step, &brought)? {
            Found::Change(change) => {
                let files = landings.files(&change)?;
                if files.is_empty() {
                    only_brought_along.extend(change.of_others.iter().map(|(other, _)| *other));
                } else {
                    parts.push(Part {
                        landed: step.commit.clone(),
                        change,
                        files,
                    });
                }
            }
            Found::CannotBeToldApart(Mixed {
                change,
                files,
                with,
            }) => {
                unclear.extend(files);
                mixed_with.extend(with);
                parts.push(Part {
                    landed: step.commit.clone(),
                    files: landings.files(&change)?,
                    change,
                });
            }
        }
    }
    if parts.is_empty() && !only_brought_along.is_empty() {
        return Err(NotUndone::OnlyWorkOfOthers {
            unit: unit.id,
            commit: newest.commit.clone(),
            others: only_brought_along,
        });
    }
    if parts.is_empty() {
        return Err(NotUndone::NoChangeOfItsOwn {
            unit: unit.id,
            commit: newest.commit.clone(),
        });
    }
    let later = later_units(&landings, store, &all, &brought, unit.id, &parts, &tip)?;
    let mut commits = Vec::new();
    for part in parts.iter().rev() {
        for commit in landings.own_commits(&part.change)? {
            if !commits.contains(&commit) {
                commits.push(commit);
            }
        }
    }
    let revert = if unclear.is_empty() {
        reverted(&landings, asked, unit, &parts, &tip, why)?
    } else {
        Revert::Conflicts {
            files: unclear.into_iter().collect(),
        }
    };
    let git_ref = undo_ref(unit.id);
    match &revert {
        Revert::Made { commit, .. } => {
            git.run(root, &["update-ref", &git_ref, commit])?;
        }
        Revert::Conflicts { .. } => {
            git.run(root, &["update-ref", "-d", &git_ref])?;
        }
    }
    let (commit, conflicts) = match &revert {
        Revert::Made { commit, .. } => (Some(commit.as_str()), None),
        Revert::Conflicts { files } => (None, Some(files.join(" "))),
    };
    tracing::info!(
        name: "undo.made",
        undone = unit.id.0,
        tip,
        commit,
        conflicts,
        why,
        "undo.made"
    );
    Ok(Undone {
        landed: parts.iter().map(|part| part.landed.clone()).collect(),
        commits,
        left_beside: parts
            .iter()
            .flat_map(|part| part.change.left_beside.clone())
            .collect(),
        mixed_with: mixed_with.into_iter().collect(),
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

struct Part {
    landed: String,
    change: Change,
    files: BTreeSet<String>,
}

fn reverted(
    landings: &Landings<'_>,
    asked: &Undoing<'_>,
    unit: &Unit,
    parts: &[Part],
    tip: &str,
    why: &str,
) -> Result<Revert, NotUndone> {
    let mut at = tip.to_owned();
    let mut conflicts = BTreeSet::new();
    for part in parts.iter().rev() {
        let Change { before, after, .. } = &part.change;
        match landings.merged(Some(after), &at, before)? {
            Ok(tree) => at = landings.commit(&tree, &[&at], "one landing taken out")?,
            Err(files) => conflicts.extend(files),
        }
    }
    if !conflicts.is_empty() {
        return Ok(Revert::Conflicts {
            files: conflicts.into_iter().collect(),
        });
    }
    let tree_of = |commit: &str| {
        landings
            .git
            .run(asked.root, &["rev-parse", &format!("{commit}^{{tree}}")])
    };
    let tree = tree_of(&at)?;
    if tree == tree_of(tip)? {
        return Err(NotUndone::GoneAlready {
            unit: unit.id,
            branch: asked.branch.to_owned(),
        });
    }
    let landed: Vec<&str> = parts.iter().map(|part| part.landed.as_str()).collect();
    let message = format!(
        "Undo unit {}: {}\n\n{why}\n\nIt landed as {}.",
        unit.id,
        unit.title,
        landed.join(", ")
    );
    Ok(Revert::Made {
        commit: landings.commit(&tree, &[tip], &message)?,
        git_ref: undo_ref(unit.id),
    })
}

fn later_units(
    landings: &Landings<'_>,
    store: &Store,
    all: &[LandingStep],
    brought: &Brought,
    undone: UnitId,
    parts: &[Part],
    tip: &str,
) -> Result<Vec<LaterUnit>, NotUndone> {
    let offline = Landings {
        remote: None,
        ..*landings
    };
    let mut touched: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    let mut found: BTreeMap<UnitId, (String, BTreeSet<String>)> = BTreeMap::new();
    for part in parts {
        let since = landings.between(&part.landed, tip)?;
        for step in all {
            if step.unit == undone || !since.contains(&step.commit) {
                continue;
            }
            if let Entry::Vacant(untold) = touched.entry(step.effect) {
                let change = match offline.change_of(step, brought) {
                    Ok(Found::Change(change)) => change,
                    Ok(Found::CannotBeToldApart(mixed)) => mixed.change,
                    Err(NotUndone::HeadMissing { .. }) => landings.whole(&step.commit)?,
                    Err(error) => return Err(error),
                };
                untold.insert(landings.files(&change)?);
            }
            let shared = touched[&step.effect].intersection(&part.files).cloned();
            let mut shared = shared.peekable();
            if shared.peek().is_some() {
                let (landed, files) = found.entry(step.unit).or_default();
                landed.clone_from(&step.commit);
                files.extend(shared);
            }
        }
    }
    let conn = store.sql()?;
    found
        .into_iter()
        .map(|(unit, (landed, files))| {
            let title = conn.query_row(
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
